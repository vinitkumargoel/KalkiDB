"use strict";
// The page "Buckets": the list of all buckets, how a new one is made, and the head above the tabs of one bucket. Its tab "Settings" is in
// bucket.js, "Monitoring" in storage.js. Names of styles that only these pages have begin with "bk-", see buckets.css.

Object.assign(SIGNS, {
  globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.6 2.6 3.8 5.6 3.8 9s-1.2 6.4-3.8 9c-2.6-2.6-3.8-5.6-3.8-9S9.4 5.6 12 3z"/>',
  history: '<path d="M3.5 12a8.5 8.5 0 1 0 2.6-6.100L3.5 8.5"/><path d="M3.5 3.500v5h5M12 7.500V12l3 2"/>',
  gauge: '<path d="M4.5 18.500a9 9 0 1 1 15 0"/><path d="M12 13.500l4-4.5"/>',
  bell: '<path d="M6 9.500a6 6 0 0 1 12 0c0 5.5 2 7 2 7H4s2-1.5 2-7M10 20a2.2 2.2 0 0 0 4 0"/>',
  tag: '<path d="M3.5 4.500v7l9 9 8-8-9-9h-7a1 1 0 0 0-1 1z"/><path d="M8 8v.01"/>',
  web: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18M6.5 6.500h.01M9.5 6.500h.01"/>',
});

/** What the list shows: buckets with `q` in their names, of the kind `see`, in the order `sort`. */
const B = { q: "", see: "all", sort: "name", down: false };

// ---- pieces ----
const bkBadge = (kind, look, text, title = "") => `<span${title ? ` title="${esc(title)}"` : ""}>${badge(sign(look) + text, kind)}</span>`;
/** Whether anyone may read the bucket, from what filesStatus says of it. */
const bkAccess = s => !s ? "" : s.public === "all" ? bkBadge("warn", "globe", "Public") : s.public ? bkBadge("warn", "globe", "Partly public", "Anyone may read some of the files, or see their names") : bkBadge("", "lock", "Private");
/** A switch that does something at once, or asks first: it stands where it is until the page is drawn anew. */
const bkSwitch = (act, arg, on, name) => `<button type="button" role="switch" class="bk-switch" aria-checked="${!!on}" aria-label="${esc(name)}" data-act="${act}" data-arg="${esc(arg)}"></button>`;
/** What opens a row, for the keyboard and for screen readers: the click goes on to the row, which is what the mouse may use as a whole. */
const bkOpener = text => `<button type="button" class="link bk-opener"><b>${text}</b></button>`;
/** The same for a row that leads to a page, so that it can be opened in a new tab too. */
const bkLink = (to, text) => `<a class="bk-opener" href="${esc(to)}"><b>${text}</b></a>`;
document.addEventListener("click", e => { if (e.target.closest("tr[data-act] a.bk-opener")) { if (e.ctrlKey || e.metaKey || e.shiftKey) e.stopPropagation(); else e.preventDefault() } }, true);
/** What keeps a bucket from being deleted, in words. */
const bkHolds = s => [Number(s?.files) && many(s.files, "file"), Number(s?.oldFiles) && many(s.oldFiles, "older version")].filter(Boolean).join(" and ");
/** Everything that takes room in a bucket: files, older versions, and what has come of uploads. */
const bkRoom = s => storeSum(s || {}, "bytes", "oldBytes", "partBytes");
const bkUrl = name => `${s3Url()}/${name}`;
const bkCopy = (text, what) => `<span class="bk-copy"><code title="${esc(text)}">${esc(text)}</code><button type="button" class="only" data-act="copy" data-arg="${esc(text)}" aria-label="Copy ${what}">${sign("copy")}</button></span>`;
/** Numbers that belong together, on top of a card: [name, value, help] of each. */
const bkTiles = all => `<div class="tiles strip bk-tiles">${all.filter(Boolean).map(t => tile(...t)).join("")}</div>`;

// ---- all buckets ----
/** What follows #buckets in the address, for each tab. The settings of a bucket are at #buckets/its-name/settings, its files at #files/its-name/. */
const BUCKETS_AT = { buckets: "", overview: "monitoring", jobs: "jobs", tiers: "cheaper-storage", keys: "keys", access: "access", functions: "functions", use: "connect" };
const atSettings = () => rest()[1] === "settings";
V.buckets = {
  load: async () => {
    const [name] = rest();
    if (atSettings()) { F.tab = "settings"; await loadBuckets(); openNamed(name); return loadBucketTab() }
    F.all = Object.keys(BUCKETS_AT).find(k => name && BUCKETS_AT[k] === name) || "buckets";
    await Promise.all([loadBuckets(), ({ keys: () => Promise.all([loadS3Keys(), tempKeys.load()]), access: () => loadS3Keys().then(() => grLoad(true)), functions: fnLoad, use: () => null, jobs: loadJobs, tiers: loadTiers }[F.all] || loadStorage)()]);
  },
  html: () => atSettings() ? bucketFrame("settings", bucketTab) : head("Buckets", "Object storage beside your database, for any program that speaks S3.", F.all === "keys" ? ME.auth && F.keys?.length ? btn("news3key", "Create key", "main") : "" : F.all === "tiers" ? BT.all?.length ? btn("btnew", "Add storage", "main") : "" : F.all === "jobs" ? BJ.all?.length && bjMay() ? btn("bjnew", "New job", "main") : "" : F.all === "access" ? grTop() : F.all === "functions" ? fnRight() : F.makes && F.buckets?.length && F.all !== "use" ? btn("newbucket", "Create bucket", "main") : "")
    + tabsOf(BUCKETS_TABS, F.all) + { buckets: bucketList, overview: storagePage, jobs: jobsPage, tiers: tiersPage, keys: () => s3KeysPage() + tempKeys.part(), access: grPage, functions: fnPage, use: usePage }[F.all](),
  crumbs: () => atSettings() ? F.bucket ? [[F.bucket, placeUrl(F.bucket, F.folder)], "Settings"] : [F.lost] : F.all === "buckets" ? [] : [BUCKETS_TABS[F.all]],
  get tick() { return atSettings() ? undefined : { overview: storageTick, jobs: jobsTick, keys: tempKeys.tick }[F.all] },
  show: () => F.all === "jobs" ? jobsShow() : F.all === "keys" ? tempKeys.show() : storageShow(),
};
const noBuckets = () => empty("buckets", "There are no buckets yet", `A bucket holds files such as images, backups and exports. ${F.makes ? "Create one here, or let a program do it over S3." : "Your user may not make one."}`, F.makes ? btn("newbucket", "Create bucket", "main") : "");

/** Numbers of all buckets, and which of them take the most room. */
function bkSummary() {
  const all = F.buckets.map(b => F.stats.get(b.name)).filter(Boolean), counts = all.length && all.every(s => s.files != null), sum = f => all.reduce((n, s) => n + f(s), 0), left = storeLeft(), total = sum(bkRoom), old = sum(s => storeSum(s, "oldBytes"));
  if (!all.length) return "";
  return `<section class="bk-sum">${bkTiles([["Storage used", counts ? size(total) : "Counting", counts && old ? `${size(old)} in older versions` : ""], ["Files", counts ? num(sum(s => Number(s.files))) : "Counting"], ["Buckets", num(F.buckets.length), (n => n ? `${num(n)} public` : "All private")(all.filter(s => s.public).length)], left != null && ["Free space", size(left), storeTight() ? state("warn", "Running low") : ""]])}${counts ? bkSplit(all, total) : ""}</section>`;
}
function bkSplit(all, total) {
  const big = all.filter(bkRoom).sort((a, b) => bkRoom(b) - bkRoom(a)), top = big.slice(0, big.length > 5 ? 4 : 5), others = big.slice(top.length), part = (name, n) => ({ name, value: n, text: `${size(n)} <span class="help">${bkShare(100 * n / total)}</span>` });
  return big.length < 2 ? "" : split([...top.map(s => part(esc(s.name), bkRoom(s))), ...others.length ? [{ ...part(many(others.length, "other bucket"), others.reduce((n, s) => n + bkRoom(s), 0)), color: "-rest" }] : []]);
}
const bkShare = p => p > 0 && p < 1 ? "<1%" : `${num(p)}%`;

const BK_ORDER = { name: b => b.name, at: b => +(b.at || 0), files: (b, s) => Number(s?.files || 0), size: (b, s) => bkRoom(s) };
function bkShown() {
  const of = b => F.stats.get(b.name), by = BK_ORDER[B.sort], q = B.q.trim().toLowerCase();
  const all = F.buckets.filter(b => b.name.includes(q) && (B.see === "all" || (B.see === "public") === !!of(b)?.public)).sort((a, b) => { const x = by(a, of(a)), y = by(b, of(b)); return x < y ? -1 : x > y ? 1 : 0 });
  return B.down ? all.reverse() : all;
}
function bkLimit(s) {
  const of = s && storeLimit(s), m = s?.most || {};
  return of == null ? '<span class="help">No limit</span>' : `<div class="bk-limit"><span>${bkShare(of)} of ${m.bytes && 100 * bkRoom(s) / Number(m.bytes) >= of - 1e-9 ? size(m.bytes) : many(m.files, "file")}</span>${meter(of)}</div>`;
}
function bkRows() {
  const has = s => [s?.versions === "on" && bkBadge("", "history", "Versioning"), s?.rules && bkBadge("", "trash", many(s.rules, "lifecycle rule"))].filter(Boolean).join("");
  const rows = bkShown().map(b => { const s = F.stats.get(b.name), n = esc(b.name); return `<tr data-act="storebucket" data-arg="${n}"><td class="bk-name" title="${n}"><span class="named"><span class="bk-tile">${sign("buckets")}</span>${bkLink(placeUrl(b.name, ""), n)}</span></td><td>${bkAccess(s)}</td><td class="n">${!s ? "" : s.files == null ? '<span class="help">Counting</span>' : `${num(s.files)}<span class="bk-unit"> ${Number(s.files) === 1 ? "file" : "files"}</span>`}</td><td class="n">${s?.bytes == null ? "" : size(bkRoom(s))}</td><td class="wide ${s && storeLimit(s) == null ? "bk-less" : ""}">${bkLimit(s)}</td><td class="bk-has">${has(s)}</td><td class="nowrap bk-less">${b.at ? day(b.at) : ""}</td><td class="n">${menuBtn([{ text: "Open files", act: "storebucket", arg: b.name, sign: "files" }, { text: "Settings", act: "bksettings", arg: b.name, sign: "settings" }, { text: "Copy S3 address", act: "copy", arg: bkUrl(b.name), sign: "copy" }, ...F.writes ? ["-", { text: "Delete", act: "dropbucket", arg: b.name, sign: "trash", danger: true }] : []], { name: `More for ${n}` })}</td></tr>` });
  const by = (k, text, n) => sortHead(text, "bksort", k, B.sort === k ? B.down ? -1 : 1 : 0, n);
  return table([by("name", "Name"), "Access", by("files", "Files", true), by("size", "Size", true), "Limit", "Features", by("at", "Created"), ""], rows, B.q || B.see !== "all" ? "No bucket matches." : "", "bk-list");
}
function bucketList() {
  if (!F.buckets.length) return noBuckets();
  return `${bkSummary()}<div class="toolbar">${searchBox("bkq", "Find a bucket", B.q)}${seg("Access", "bksee", { all: "All", private: "Private", public: "Public" }, B.see)}</div><div id="bklist">${bkRows()}</div>`;
}
document.addEventListener("input", e => { if (e.target.id === "bkq") { B.q = e.target.value; put("bklist", bkRows()) } });

// ---- the page of one bucket ----
/** What both of its tabs are in. */
const bucketFrame = (tab, body, right = "") => F.lost ? head(esc(plain(F.lost))) + empty("buckets", "There is no such bucket", "It was deleted, or your user may not see it.", '<a class="btn main" href="#buckets">Show all buckets</a>')
  : !F.bucket ? head("Buckets", "Object storage beside your database, for any program that speaks S3.") + noBuckets() : bucketHead(right) + tabsOf(FILE_TABS, tab) + body();
const filesPage = () => bucketFrame("files", bucketPage, filesRight());
/** The same above both tabs. The name is a button that goes to another bucket. */
function bucketHead(right = "") {
  const s = F.stats.get(F.bucket), n = esc(F.bucket);
  return `<div class="head bk-head"><span class="bk-tile big">${sign("buckets")}</span><div><div class="row"><h1>${F.buckets.length > 1 ? `<button type="button" class="bk-pick" data-act="bkpick" aria-haspopup="dialog" aria-expanded="false" aria-label="${n}, go to another bucket"><span class="cut">${n}</span>${sign("both")}</button>` : `<span class="cut">${n}</span>`}</h1>${bkAccess(s)}${s?.versions === "on" ? bkBadge("", "history", "Versioning") : ""}</div><p id="bkline">${bucketLine()}</p></div><div class="row">${right}</div></div>`;
}
/** Its numbers in a line. */
function bucketLine() {
  const s = F.stats.get(F.bucket), b = F.buckets.find(b => b.name === F.bucket), old = Number(s?.oldFiles || 0);
  return [s?.files != null && many(s.files, "file"), s?.bytes != null && size(bkRoom(s)), old && many(old, "older version"), b?.at && `<span class="bk-made">Created ${day(b.at)}</span>`].filter(Boolean).join('<span class="bk-sep"> · </span>');
}
/** For when files were stored or deleted: asks for the numbers and puts them into the head, without drawing the page anew. */
async function bucketAgain() { await may(loadStats()); put("bkline", bucketLine()) }

// ---- a new bucket ----
/** What is wrong with a name, as the server would say it. Nothing, if it is right. */
function bkWrong(name) {
  if (F.buckets?.some(b => b.name === name)) return `There is a bucket ${name} already.`;
  if (!/^[a-z0-9.-]{3,63}$/.test(name)) return "A name has 3 to 63 lowercase letters, digits, dots and dashes.";
  if (!/^[a-z0-9].*[a-z0-9]$/.test(name)) return "A name begins and ends with a letter or a digit.";
  if (name.includes("..") || /^\d+(\.\d+){3}$/.test(name)) return "A name can't look like an IP address, or have two dots in a row.";
  return "";
}
const bkForm = () => `<label class="bk-new">Name<input name="bucket" autocomplete="off" spellcheck="false" autocapitalize="none" maxlength="63" placeholder="product-photos" required aria-describedby="bkhint"><span class="help" id="bkhint">3 to 63 lowercase letters, digits, dots and dashes.</span></label>
<fieldset><legend>Access</legend><div class="choices">${choice("access", "private", `${sign("lock")}Private`, "Only keys and signed links can read files.", true)}${choice("access", "public", `${sign("globe")}Public`, F.opens ? "Anyone with the address of a file can read it." : "Takes a user who also manages the database kalkidb_files.").replace("<input ", F.opens ? "<input " : "<input disabled ")}</div>
<div class="bk-sure" hidden>${alert(`<label class="check"><input type="checkbox" name="sure" value="1" aria-describedby="bksure"><span>I understand that anyone can read every file in this bucket, without a key or a sign-in.</span></label><p class="bk-err" id="bksure" role="alert" hidden>Confirm this, or choose Private.</p>`, "warn")}</div></fieldset>
<div class="settings-list bk-opts"><div class="setting">${toggle("versions", false, "Versioning", "Files that are replaced or deleted can be brought back. Takes more space.")}</div>
${F.opens ? `<div class="setting">${toggle("locks", false, "Object lock", "Files can be locked, so that nobody deletes them before a date. Turns on versioning, and can't be turned off again.")}</div>` : ""}
${setting("Storage limit", "Uploads that would go over it are refused.", `<span class="bk-most"><input name="bytes" inputmode="decimal" placeholder="No limit" aria-label="At most" autocomplete="off"><select name="unit" aria-label="Unit">${BS_UNITS.map(([u]) => `<option ${u === "GB" ? "selected" : ""}>${u}</option>`).join("")}</select></span>`)}</div>`;
document.addEventListener("input", e => {
  const form = e.target.closest?.("dialog form");
  if (!form || !$(".bk-new", form)) return;
  if (e.target.name === "bucket") {
    const name = e.target.value.trim(), wrong = name && bkWrong(name), hint = $("#bkhint");
    hint.className = wrong && (name.length > 2 || /[^a-z0-9.-]/.test(name)) ? "bk-err" : "help";
    hint.innerHTML = !name || wrong && hint.className === "help" ? "3 to 63 lowercase letters, digits, dots and dashes." : wrong ? esc(wrong) : `Address: <code>${esc(bkUrl(name))}</code>`;
  }
  if (e.target.name === "sure") { $("#bksure").hidden = true; e.target.removeAttribute("aria-invalid"); $(".err", form).hidden = true }
  if (e.target.name === "access") $(".bk-sure", form).hidden = e.target.value !== "public";
});
async function bkMake(f) {
  const bucket = f.get("bucket").trim(), wrong = bkWrong(bucket), open = f.get("access") === "public", bytes = bsBytes(f);
  if (wrong) throw Error(wrong);
  if (open && !f.get("sure")) { const box = $("[name=sure]", dlg); $("#bksure").hidden = false; box.setAttribute("aria-invalid", "true"); box.focus(); throw Error("") }
  await askFiles("make", { bucket, ...f.get("locks") && { locks: true } });
  // it is there from here on: if one of the rest fails, the page of the bucket is where to go on
  const set = (setting, to, more = {}) => askBucket("set", { bucket, setting, to, stamp: 0, ...more }); // (a new bucket has no settings, and 0 is the stamp of none)
  let failed = "";
  try {
    if (f.get("versions") && !f.get("locks")) await set("versions", "on");
    if (bytes) await set("most", { bytes });
    if (open) await set("public", { read: [""], list: false }, { sure: bucket });
  } catch (e) { failed = e.message }
  openBucket(bucket);
  await toBucket(failed ? "settings" : "files");
  say(failed ? `Bucket created, but not all of its settings were saved. ${failed}` : "Bucket created.");
}

// ---- what buttons do ----
Object.assign(ACT, {
  newbucket: () => ask("Create a bucket", bkForm(), "Create bucket", bkMake, "main", { help: F.opens ? "You can change everything later but the name, and object lock once it is on." : "You can change everything but the name later." }),
  dropbucket: async name => {
    const bucket = name || F.bucket;
    await may(loadStats());
    const holds = bkHolds(F.stats.get(bucket));
    if (holds) return ask(`${esc(bucket)} isn't empty`, `<p>It still holds ${holds}. Only an empty bucket can be deleted, so delete them first.</p>`, "Go to files", async () => { openBucket(bucket); await toBucket() });
    sure(`Delete bucket ${esc(bucket)}?`, "This can't be undone. Keys that name the bucket stay as they are.", bucket, "Delete bucket", async () => { await askFiles("drop", { bucket }); await toBuckets("buckets"); say("Bucket deleted.") });
  },
  bksort: by => { B.down = B.sort === by ? !B.down : by !== "name"; B.sort = by; put("bklist", bkRows()); $(`#bklist [data-act=bksort][data-arg=${by}]`)?.focus({ preventScroll: true }) },
  bksee: k => { B.see = k; $$("[data-act=bksee]").forEach(b => b.setAttribute("aria-pressed", b.dataset.arg === k)); put("bklist", bkRows()) },
  bkgo: name => { openBucket(name); return toBucket(F.tab) },
  bksettings: name => { openBucket(name); return toBucket("settings") },
  bkpick: (_, b) => {
    const all = F.buckets.map(x => ({ text: `<span class="cut">${esc(x.name)}</span>`, act: "bkgo", arg: x.name, on: x.name === F.bucket }));
    openPop(b, `${F.buckets.length > 8 ? searchBox("bkfind", "Find a bucket") : ""}<div class="menu bk-all">${menuItems(all)}</div><div class="menu">${menuItems(["-", { text: "All buckets", act: "storageall", sign: "buckets" }])}</div>`, { name: "Buckets" });
    $("#pop [aria-checked=true]")?.scrollIntoView({ block: "nearest" });
  },
  bklimit: name => { openBucket(name); BS.to = "Storage limit"; return toBucket("settings") },
  storageall: () => toBuckets("buckets"),
});
// in the list of buckets under the name of one: its field finds, and the arrows go through what is left
document.addEventListener("input", e => { if (e.target.id === "bkfind") for (const x of $$(".bk-all button")) x.hidden = !x.dataset.arg.includes(e.target.value.trim().toLowerCase()) });
pop.addEventListener("keydown", e => {
  const all = $(".bk-all", pop) ? $$("button", pop).filter(x => !x.hidden) : [], now = all.indexOf(document.activeElement), to = { ArrowDown: now + 1, ArrowUp: now < 0 ? -1 : now - 1 }[e.key];
  if (all.length && to != null) { e.preventDefault(); all.at(to % all.length).focus() }
});
