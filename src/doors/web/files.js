"use strict";
// The page "Files": buckets, the files in them, and the keys for programs. What is done with files is in file.js and upload.js. All of it is
// loaded before app.js, which has the pieces that all pages are made of; nothing here runs before that has. src/doors/dashboard/stored.rs answers.

/** What the page shows. `from` holds after which name, or file, each page begins, up to the one shown; `ups` the uploads, also of folders
 *  that are not; `find` what is looked for, null: the folder is shown as it is;
 *  `stats`: what filesStatus says of each bucket; `lost`: the bucket that the address names and that isn't there;
 *  `gone`: deleted files are shown; `keeps` whether the bucket keeps versions. */
const F = { tab: "files", all: "buckets", buckets: null, stats: new Map(), bucket: "", lost: "", folder: "", find: null, sort: "name", down: false, from: [], work: null, file: null, gone: false, keeps: "", list: null, wrong: "", picked: new Set(), writes: false, opens: false, ups: [], keys: null, turn: 0 };
const WHO_GIVES = "A user with the role root or userAdminAnyDatabase can allow it: on the page Users, with the button Files beside your name, or in mongosh with the role read (see) or readWrite (see and change) on the database kalkidb_files.";
const askFiles = (what, more = {}) => own("files", { do: what, ...more }).catch(e => { throw e.code === 13 ? new Refused(`Your user may not ${/^(buckets|list|find|card|versions|deleted|there|zip)$/.test(what) ? "see" : "change"} files. ${WHO_GIVES}`, 0) : e });
const askS3Keys = (what, more = {}) => cmd("admin", { manageS3Keys: what, ...more });
const fileUrl = (key, more = "") => `/file?bucket=${encodeURIComponent(F.bucket)}&key=${encodeURIComponent(key)}${more}`;
const fileName = key => key.replace(/\/$/, "").split("/").pop() || key;
const s3Url = () => urlOf(ME.s3At, ME.s3Port || ME.port + 4000, "");

const loadStats = async () => F.stats = new Map((await look("admin", { filesStatus: 1 })).buckets.map(b => [b.name, b]));
async function loadBuckets() {
  const [r] = await Promise.all([askFiles("buckets"), may(loadStats())]);
  F.buckets = r.buckets; F.writes = r.writes; F.opens = r.opens;
  if (!F.buckets.some(b => b.name === F.bucket)) openBucket(F.buckets[0]?.name || "");
}
function openBucket(name) { F.bucket = name; openFolder("") }
function openFolder(name) { Object.assign(F, { folder: name, find: null, sort: "name", down: false, gone: false, from: [], list: null, wrong: "" }); F.picked.clear() }
/** The page shows files from many folders: some that are looked for, or all in another order. */
const finding = () => F.gone || !!F.find || F.sort !== "name" || F.down;
/** What the names of all that is listed begin with, and is not shown. */
const listBase = () => F.find && !F.find.here ? "" : F.folder;
/** A search as the server wants it. */
function wanted() {
  const w = F.find || {}, o = { bucket: F.bucket, prefix: listBase(), sort: F.sort, down: F.down }, mb = v => Math.round(parseFloat(v.replace(",", ".")) * 1e6);
  if (w.text) o.text = w.text;
  if (w.kind) o.kind = w.kind;
  if (w.least) o.least = mb(w.least);
  if (w.most) o.most = mb(w.most);
  if (w.since) o.since = new Date(w.since + "T00:00");
  if (w.until) { o.until = new Date(w.until + "T00:00"); o.until.setDate(o.until.getDate() + 1) }
  if (F.from.length) o.after = F.from.at(-1);
  return o;
}
async function loadFolder() {
  const mine = ++F.turn; // a late answer to an earlier question changes nothing
  if (!F.bucket) return;
  try {
    const r = F.gone ? await askFiles("deleted", { bucket: F.bucket, prefix: F.folder, ...F.from.length && { after: F.from.at(-1) } }).then(r => ({ files: r.files, folders: [], next: r.after, early: r.early, versions: F.keeps })) : finding() ? await askFiles("find", wanted()).then(r => ({ files: r.files, folders: [], next: r.after, early: r.early, versions: r.versions })) : await askFiles("list", { bucket: F.bucket, prefix: F.folder, after: F.from.at(-1) || "" });
    if (mine !== F.turn) return;
    F.list = r; F.keeps = r.versions || ""; F.wrong = "";
    const there = new Set([...r.folders, ...r.files.map(f => f.key)]);
    F.picked.forEach(k => there.has(k) || F.picked.delete(k));
  } catch (e) { if (e.code === "gone" || e.code === 401) throw e; if (mine === F.turn) { F.list = null; F.wrong = e.message } }
}
async function loadS3Keys() {
  F.keys = null; F.noKeys = "";
  if (ME.auth) try { F.keys = (await askS3Keys("list")).keys } catch (e) { if (e.code === "gone" || e.code === 401) throw e; F.noKeys = explained(e) }
}
/** Opens the bucket that the address names. `lost`: there is none of this name. */
function openNamed(name) {
  F.lost = name && !F.buckets.some(b => b.name === name) ? name : "";
  if (F.lost) openBucket(""); else if (name && name !== F.bucket) openBucket(name);
}
async function loadFiles() {
  const [name] = rest();
  F.tab = "files";
  await loadBuckets(); openNamed(name);
  if (!name && F.bucket && location.hash === "#files") history.replaceState(null, "", hrefTo("files", F.bucket));
  await loadFolder();
}
const newFolder = () => load(true, loadFolder);

// ---- what it looks like ----
/** The page of one bucket has the first two, the page of all of them the others. */
const FILE_TABS = { files: "Files", settings: "Settings" }, BUCKETS_TABS = { buckets: "Buckets", overview: "Monitoring", keys: "Keys", use: "Connect" };
const tabsOf = (all, now) => `<div class="tabs" role="tablist">${Object.entries(all).map(([k, t]) => `<button type="button" role="tab" data-act="ftab" data-arg="${k}" aria-selected="${now === k}">${t}</button>`).join("")}</div>`;
/** To another page, by its name or with an address from hrefTo(), without an empty one in between. */
const turnTo = page => { const to = page[0] === "#" ? page : "#" + page, here = location.hash === to; if (!here) history.pushState(null, "", to); D.fail = null; return load(here) };
const toBucket = (tab = "files") => turnTo(tab === "settings" ? hrefTo("buckets", F.bucket, "settings") : hrefTo("files", F.bucket)), toBuckets = tab => turnTo(BUCKETS_AT[tab] ? hrefTo("buckets", BUCKETS_AT[tab]) : "buckets");
function bucketPage() {
  const pick = `<label class="pick">Bucket<select data-change="bucket">${F.buckets.map(b => `<option ${b.name === F.bucket ? "selected" : ""}>${esc(b.name)}</option>`).join("")}</select></label>`;
  const tree = `<nav class="tree" aria-label="Buckets">${F.buckets.length > 8 ? sifter() : ""}<div><h3 class="help">Buckets</h3>${F.buckets.map(b => `<button type="button" data-act="bucket" data-arg="${esc(b.name)}" title="${esc(b.name)}" ${b.name === F.bucket ? 'aria-current="true"' : ""}><span>${esc(b.name)}</span></button>`).join("")}</div></nav>`;
  const parts = F.folder.split("/").slice(0, -1), path = [F.bucket, ...parts].map((p, i, all) => i === all.length - 1 ? `<b>${esc(plain(p) || "/")}</b>` : btn("folder", esc(plain(p) || "/"), "link", parts.slice(0, i).map(p => p + "/").join(""))).join('<span class="help">/</span>');
  return `<div id="ups">${uploads()}</div><div id="work">${workBar()}</div>${pick}<div class="browse">${tree}<div class="col"><div class="head"><nav class="row path" aria-label="Folder">${F.folder ? path : ""}</nav><div class="row">${F.keeps ? btn("goners", F.gone ? "Back to the files" : "Deleted files") : ""}${F.writes && !F.gone ? btn("newfolder", "New folder") + (ME.s3Port && ME.auth ? btn("uplink", "Link for uploading") : "") : ""}</div></div>
${F.writes ? "" : alert(`Your user may see files, but not change them. ${WHO_GIVES}`, "info")}${F.gone ? `<p class="help">Files that were deleted ${F.folder ? "from this folder and those in it" : "from this bucket"}, of which older versions are kept.</p>` : findForm()}
${F.wrong ? alert(esc(F.wrong)) : F.list ? fileTable() : '<p class="help">Loading.</p>'}</div></div>`;
}
const FILE_KINDS = { image: "Images", film: "Films", sound: "Sound", pdf: "PDF", text: "Text and data", office: "Office documents", archive: "Archives" };
function findForm() {
  const w = F.find || {}, field = (name, t, more) => `<label>${t}<input name="${name}" value="${esc(w[name] || "")}" autocomplete="off" ${more}></label>`;
  return `<form class="find files" data-form="filefind">${field("text", "Part of the name", 'spellcheck="false"')}<label>Kind<select name="kind"><option value="">Any</option>${Object.entries(FILE_KINDS).map(([k, t]) => `<option value="${k}" ${w.kind === k ? "selected" : ""}>${t}</option>`).join("")}</select></label><div class="row"><button>Find</button>${finding() ? btn("allfiles", "Clear") : ""}</div>
<details ${w.least || w.most || w.since || w.until || w.here ? "open" : ""}><summary>Size, time and place</summary><div class="more">${field("least", "At least, in MB", 'inputmode="decimal"')}${field("most", "At most, in MB", 'inputmode="decimal"')}${field("since", "Stored since", 'type="date"')}${field("until", "Stored until", 'type="date"')}${F.folder ? `<label>Where<select name="here"><option value="">In the whole bucket</option><option value="1" ${w.here ? "selected" : ""}>In this folder and those in it</option></select></label>` : ""}</div></details><p class="err" role="alert" hidden></p></form>`;
}
/** The head of a column that files can be sorted by. */
const sorter = (by, t) => btn("sortfiles", `${t}${F.sort === by ? F.down ? " ↓" : " ↑" : ""}`, "link", by);
function fileTable() {
  const { files, folders, next, early } = F.list, n = files.length + folders.length, base = listBase();
  const box = (key, name) => `<td class="box"><input type="checkbox" data-act="pickfile" data-arg="${esc(key)}" aria-label="Select ${esc(plain(name))}" ${F.picked.has(key) ? "checked" : ""}></td>`;
  const rows = folders.map(f => { const name = f.slice(base.length); return `<tr data-act="folder" data-arg="${esc(f)}" tabindex="0">${box(f, name)}<td class="cut" title="${esc(plain(f))}">${sign("files")}<b>${esc(plain(name))}</b></td><td class="help">Folder</td><td></td><td></td></tr>` })
    // (a file with the name of the folder itself: some programs make one, so that an empty folder can be seen)
    .concat(files.map(f => { const name = f.key.slice(base.length) || "(the folder itself)"; return `<tr data-act="${F.gone ? "gonefile" : "file"}" data-arg="${esc(f.key)}" tabindex="0">${box(f.key, name)}<td class="cut" title="${esc(plain(f.key))}">${sign(/^image\//.test(f.type) ? "image" : "file")}${esc(plain(name))}</td>${F.gone ? "" : `<td class="cut">${esc(f.type)}</td><td class="n">${size(f.size)}</td>`}<td class="nowrap">${f.at.toLocaleString("en-GB", { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" })}</td></tr>` }));
  return `${early ? alert("There are very many files here, and not all have been looked at yet. Search on for the rest.", "info") : ""}${finding() && !F.find && !F.gone ? `<p class="help">All files ${F.folder ? "in this folder and those in it" : "of the bucket"}, in this order.</p>` : ""}<div id="picked">${pickedBar()}</div>${table(['<span class="hidden">Select</span>', ...F.gone ? ["Name", "Deleted"] : [sorter("name", "Name"), "Type", ">" + sorter("size", "Size"), sorter("time", "Stored")]], rows, F.gone && !early ? "No deleted files." : early ? "Nothing found yet." : F.find ? "No file is like that." : F.from.length ? "There are no more files." : "Nothing here yet.")}
<div class="head"><span class="help">${n ? `${n === 1 ? "1 entry" : `${num(n)} entries`}${next || F.from.length ? ` on page ${F.from.length + 1}` : ""}. ` : ""}${F.writes && !finding() ? "Drop files or folders on this page to upload them here." : ""}</span>${next || F.from.length ? `<div class="row"><button type="button" data-act="filepage" data-arg="-1" ${F.from.length ? "" : "disabled"}>Previous</button><button type="button" data-act="filepage" data-arg="1" ${next ? "" : "disabled"}>${early ? "Search on" : "Next"}</button></div>` : ""}</div>`;
}
const pickedBar = () => F.picked.size ? `<div class="row"><span>${num(F.picked.size)} selected</span>${F.gone ? F.writes ? btn("undeletes", "Bring back", "small") : "" : btn("zipfiles", "Download", "small")}${F.writes && !F.gone ? btn("movefiles", F.picked.size === 1 ? "Move or rename" : "Move", "small") + btn("copyfiles", "Copy", "small") + btn("delfiles", "Delete", "small danger") : ""}${btn("unpick", "Clear selection", "small")}</div>` : "";

// ---- keys ----
const S3_MAY = { read: "Read", write: "Read and write", manage: "Read, write, and manage buckets" };
const s3Place = a => a.bucket == null ? "All buckets" : a.bucket;
const s3KeyOpen = k => !k.stopped && !k.renew && !(k.expires && k.expires <= Date.now());
const s3KeyState = k => k.renew ? state("warn", "Needs a new secret") : k.stopped ? state("warn", "Stopped") : !s3KeyOpen(k) ? state("warn", "Expired") : ME.s3Port ? state("ok", "Active") : '<span class="help">Can\'t connect</span>';
const s3Off = () => ME.s3Port ? "" : alert("<b>No program can connect yet.</b> Restart the server with one more option. Programs on this machine then connect to the port that it names. This page works without it.", "warn") + copy(`--s3 ${ME.port + 4000}`);
const s3NoAuth = () => alert("<b>This server doesn't ask for a sign-in,</b> so it can't take keys, and programs can't store files. Start it with --auth and --s3.", "warn") + copy(`kalkidb --auth --s3 ${ME.port + 4000} …`);
function s3KeysPage() {
  if (!ME.auth) return s3NoAuth();
  if (!F.keys) return alert(F.noKeys);
  if (!F.keys.length) return s3Off() + empty("api-keys", "No program has a key yet", "A program signs its requests with a key. You choose which buckets it may use, and whether it may change files.", btn("news3key", "Create key", "main"));
  const places = k => `<ul class="bk-may">${k.access.slice(0, 3).map(a => `<li><span class="tag" title="${esc(s3Place(a))}">${esc(s3Place(a))}</span> <span class="help">${S3_MAY[a.level]}</span></li>`).join("")}${k.access.length > 3 ? `<li class="help">and ${num(k.access.length - 3)} more</li>` : ""}</ul>`;
  return s3Off() + table(["Key", "State", "Access", ">Requests", "Last used", "Expires"], F.keys.map((k, i) => `<tr data-act="s3key" data-arg="${i}"><td class="bk-two">${bkOpener(esc(plain(k.label || "Unnamed")))}<span class="mono help">${esc(k.id)}</span></td><td>${s3KeyState(k)}</td><td>${places(k)}</td><td class="n">${num(k.calls || 0)}</td><td class="nowrap">${k.last ? since(k.last) : '<span class="help">Not yet</span>'}</td><td class="nowrap">${k.expires ? day(k.expires) : '<span class="help">Never</span>'}</td></tr>`), "There are no keys yet.", "bk-tall bk-keys") + '<p class="help">Each program signs its requests with its key. Requests are counted since the server started.</p>';
}
const s3Row = (a = {}) => {
  const now = "bucket" in a ? a.bucket ?? "*" : "", names = F.buckets.map(b => b.name), known = now && now !== "*" && !names.includes(now) ? [now, ...names] : names;
  return `<div class="place keyplace"><label>Bucket<select name="place"><option value="">Choose</option><option value="*" ${now === "*" ? "selected" : ""}>All buckets, also later ones</option>${known.map(b => `<option value="${esc(b)}" ${b === now ? "selected" : ""}>${esc(b)}</option>`).join("")}</select></label><label>Access<select name="level">${Object.entries(S3_MAY).map(([k, t]) => `<option value="${k}" ${a.level === k ? "selected" : ""}>${t}</option>`).join("")}</select></label>${btn("dropplace", "Remove", "small")}</div>`;
};
const s3Form = k => `<label>Name<input name="label" value="${esc(k.label || "")}" maxlength="80" placeholder="Website of the shop" autocomplete="off" required></label>
<div class="places"><h3>Permissions</h3>${(k.access || [{}]).map(s3Row).join("")}<div>${btn("adds3place", "Add another", "small")}</div></div>
<label>Or a bucket that isn't there yet<input name="newbucket" autocomplete="off" spellcheck="false" placeholder="photos"><span class="help">The key may do in it what is chosen in the first line above.</span></label>
<label>Expires on<input type="date" name="expires" value="${k.expires ? k.expires.toISOString().slice(0, 10) : ""}"><span class="help">Leave it empty for a key that never expires.</span></label>
<label>Only from these addresses<input name="from" value="${esc((k.from || []).join(", "))}" placeholder="10.1.2.0/24, 192.168.1.7" autocomplete="off"><span class="help">Leave it empty for any address.</span></label>`;
function s3From(f) {
  const levels = f.getAll("level"), access = f.getAll("place").map((p, i) => ({ bucket: p === "*" ? null : p, level: levels[i] })).filter(a => a.bucket !== "");
  if (f.get("newbucket").trim()) access.push({ bucket: f.get("newbucket").trim(), level: levels[0] || "read" });
  if (!access.length) throw Error("Choose a bucket.");
  const o = { label: f.get("label").trim(), access, from: words(f.get("from")) };
  if (f.get("expires")) { o.expires = new Date(f.get("expires") + "T23:59:59Z"); if (o.expires <= Date.now()) throw Error("The key has to end on a later day.") }
  return o;
}
/** The only time that the secret can be seen. */
function showS3Key(title, id, secret) {
  ask(title, `${alert("<b>Copy the secret now.</b> It is never shown again.", "warn")}<section><h3>Key id</h3>${copy(id)}</section><section><h3>Secret</h3>${copy(secret)}</section>
<section><h3>For the aws command</h3><p class="help">Run this in a terminal:</p>${copy(awsSetup(id, secret))}</section>`, "I have the secret", () => {});
  $(".end [data-act=cancel]", dlg).remove();
}

// ---- how programs use it ----
const awsSetup = (id, secret) => [["aws_access_key_id", id], ["aws_secret_access_key", secret], ["region", "us-east-1"], ["endpoint_url", s3Url()]].map(([k, v]) => `aws configure set ${k} ${v} --profile kalkidb`).join("\n");
function usePage() {
  if (!ME.auth) return s3NoAuth();
  const url = s3Url(), bucket = F.bucket || "photos", part = (t, help, text) => `<section><h2>${t}</h2><p class="help">${help}</p>${copy(text)}</section>`;
  return s3Off() + facts([["Address", `<code>${esc(url)}</code>`], ["Region", "us-east-1, or any other: it makes no difference"], ["Bucket names", "In the path, which most programs call path style"], ["Id and secret", `From a key: ${btn("ftab", "make one", "link", "keys")}`]])
    + part("aws command", "Once for each machine, with version 2.13 or later:", awsSetup("KEY_ID", "SECRET")) + part("Then", "Store a file, list the bucket, and make a link that holds for an hour:", `aws s3 cp photo.jpg s3://${bucket}/ --profile kalkidb\naws s3 ls s3://${bucket}/ --profile kalkidb\naws s3 presign s3://${bucket}/photo.jpg --profile kalkidb`)
    + part("Python", "With boto3:", `import boto3\nfrom botocore.config import Config\n\ns3 = boto3.client("s3", endpoint_url="${url}", region_name="us-east-1",\n    aws_access_key_id="KEY_ID", aws_secret_access_key="SECRET",\n    config=Config(s3={"addressing_style": "path"}))\ns3.upload_file("photo.jpg", "${bucket}", "photo.jpg", ExtraArgs={"ContentType": "image/jpeg"})`)
    + part("JavaScript", "With @aws-sdk/client-s3, on a server. Never put the secret into a web page:", `import { S3Client, PutObjectCommand } from "@aws-sdk/client-s3";\nimport { readFile } from "node:fs/promises";\n\nconst s3 = new S3Client({\n  endpoint: "${url}", region: "us-east-1", forcePathStyle: true,\n  credentials: { accessKeyId: "KEY_ID", secretAccessKey: "SECRET" },\n});\nawait s3.send(new PutObjectCommand({ Bucket: "${bucket}", Key: "photo.jpg", Body: await readFile("photo.jpg"), ContentType: "image/jpeg" }));`);
}

// ---- what buttons do ----
const FILE_ACTS = {
  ...UPLOAD_ACTS, ...ONE_FILE_ACTS,
  ftab: async a => { if (a in FILE_TABS) await toBucket(a); else await toBuckets(a); $("[role=tab][aria-selected=true]")?.focus({ preventScroll: true }) },
  bucket: a => { openBucket(a); return toBucket() },
  folder: a => { openFolder(a); newFolder() },
  allfiles: () => { openFolder(F.folder); newFolder() },
  filepage: a => { if (+a < 0) F.from.pop(); else if (F.list?.next) F.from.push(F.list.next); else return; F.picked.clear(); F.list = { ...F.list, next: null }; newFolder() }, // a second click before the answer does nothing
  // small names and large sizes and new files first, and the other way round with a second click
  sortfiles: by => { F.down = F.sort === by ? !F.down : by !== "name"; F.sort = by; F.from = []; F.picked.clear(); newFolder() },
  pickfile: (a, box) => { if (box.checked) F.picked.add(a); else F.picked.delete(a); put("picked", pickedBar()) },
  unpick: () => { F.picked.clear(); draw() },
  newfolder: () => ask("New folder", `<label>Name<input name="folder" autocomplete="off" required></label><p class="help">It opens empty. It stays once you have uploaded a file to it.</p>`, "Open folder", async f => {
    const name = f.get("folder").trim().replace(/^\/+|\/+$/g, "");
    if (!name) throw Error("Give the folder a name.");
    openFolder(`${F.folder}${name}/`); await newFolder();
  }),
  news3key: () => ask("New key", s3Form({}), "Create key", async f => { const r = await askS3Keys("create", s3From(f)); await again(); showS3Key("The new key", r.id, r.secret) }),
  adds3place: (_, b) => b.parentNode.insertAdjacentHTML("beforebegin", s3Row()),
  s3key: (i, tr) => {
    const k = F.keys[i];
    openSide(esc(plain(k.label || "Unnamed")), `<div class="row">${btn("edits3key", "Change", "main", i)}${btn("stops3key", k.stopped ? "Start again" : "Stop", "", i)}${btn("renews3key", "New secret", "", i)}${btn("dels3key", "Delete", "danger", i)}</div>${k.renew ? alert("This key came back from a backup without its secret. Give it a new one before it can be used.", "warn") : ""}
<section><h3>Key id</h3>${copy(k.id)}</section>${facts([["State", s3KeyState(k)], ...k.access.map((a, n) => [n ? "" : "Permissions", `${esc(s3Place(a))}<br><span class="help">${S3_MAY[a.level]}</span>`]), k.from?.length && ["Addresses", esc(k.from.join(", "))], ["Requests", `${num(k.calls || 0)} since the server started`], ["Expires", k.expires ? day(k.expires) : "Never"], ["Created", `${day(k.created)} by ${esc(k.owner)}`]])}`, tr);
  },
  edits3key: i => { const k = F.keys[i]; ask(`Change ${esc(plain(k.label || k.id))}`, s3Form(k), "Save", async f => { await askS3Keys("update", { id: k.id, expires: null, ...s3From(f) }); await again(); say("Saved. It holds from the next request.") }) },
  stops3key: async i => { const k = F.keys[i]; await askS3Keys("update", { id: k.id, stopped: !k.stopped }); await again(); say(k.stopped ? "The key works again." : "Stopped. The next request is refused.") },
  renews3key: i => { const k = F.keys[i]; ask("Make a new secret?", `<p>The secret that ${esc(plain(k.label || k.id))} has now stops working at once, and so do links signed with it. The id and what it may do stay as they are.</p>`, "Make a new secret", async () => { const r = await askS3Keys("renew", { id: k.id }); await again(); showS3Key("The new secret", r.id || k.id, r.secret) }) },
  dels3key: i => { const k = F.keys[i], name = k.label || k.id; sure(`Delete key ${esc(plain(name))}?`, "Programs that use it are refused at once, and links signed with it end.", name, "Delete key", async () => { await askS3Keys("delete", { id: k.id }); await again(); say("Key deleted.") }) },
};
const FILE_FORMS = {
  filefind: async f => {
    const w = Object.fromEntries(["text", "kind", "least", "most", "since", "until", "here"].map(k => [k, (f.get(k) || "").trim()]));
    for (const k of ["least", "most"]) if (w[k] && !/^\d{1,9}([.,]\d{1,6})?$/.test(w[k])) throw Error("A size is a number of megabytes, such as 2.5.");
    Object.assign(F, { find: Object.values(w).some(Boolean) ? w : null, from: [] }); F.picked.clear();
    await newFolder(); $("[name=text]")?.focus({ preventScroll: true });
  },
};
V.files = { under: "buckets", load: loadFiles, html: () => filesPage(), crumbs: () => [F.lost || F.bucket].filter(Boolean) };
