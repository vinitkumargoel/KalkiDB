"use strict";
// The page "Files": buckets, the files in them, and the keys for programs. It is loaded before app.js, which has the pieces that all
// pages are made of; nothing here runs before that has. src/doors/dashboard/stored.rs answers.

/** What the page shows. `from` holds after which name each page begins, up to the one shown; `ups` the uploads, also of folders that are not. */
const F = { tab: "files", buckets: null, bucket: "", folder: "", find: "", from: [], list: null, wrong: "", picked: new Set(), writes: false, ups: [], keys: null, turn: 0 };
const askFiles = (what, more = {}) => own("files", { do: what, ...more }).catch(e => { throw e.code === 13 ? new Refused("Your user may not do this with files. Seeing them takes the right to read the database kalkidb_files, and changing them the role root or readWriteAnyDatabase.", 0) : e });
const askS3Keys = (what, more = {}) => cmd("admin", { manageS3Keys: what, ...more });
const fileUrl = (key, more = "") => `/file?bucket=${encodeURIComponent(F.bucket)}&key=${encodeURIComponent(key)}${more}`;
const fileName = key => key.replace(/\/$/, "").split("/").pop() || key;
const s3Url = () => urlOf(ME.s3At, ME.s3Port || ME.port + 4000, "");

async function loadBuckets() {
  const r = await askFiles("buckets");
  F.buckets = r.buckets; F.writes = r.writes;
  if (!F.buckets.some(b => b.name === F.bucket)) openBucket(F.buckets[0]?.name || "");
}
function openBucket(name) { F.bucket = name; openFolder("") }
function openFolder(name) { Object.assign(F, { folder: name, find: "", from: [], list: null, wrong: "" }); F.picked.clear() }
async function loadFolder() {
  const mine = ++F.turn; // a late answer to an earlier question changes nothing
  if (!F.bucket) return;
  try {
    const r = await askFiles("list", { bucket: F.bucket, prefix: F.folder + F.find, after: F.from.at(-1) || "" });
    if (mine !== F.turn) return;
    F.list = r; F.wrong = "";
    const there = new Set([...r.folders, ...r.files.map(f => f.key)]);
    F.picked.forEach(k => there.has(k) || F.picked.delete(k));
  } catch (e) { if (e.code === "gone" || e.code === 401) throw e; if (mine === F.turn) { F.list = null; F.wrong = e.message } }
}
async function loadS3Keys() {
  F.keys = null; F.noKeys = "";
  if (ME.auth) try { F.keys = (await askS3Keys("list")).keys } catch (e) { if (e.code === "gone" || e.code === 401) throw e; F.noKeys = explained(e) }
}
const loadFiles = async () => { await loadBuckets(); await { files: loadFolder, overview: loadStorage, settings: loadBucketTab, keys: loadS3Keys }[F.tab]?.() };
const newFolder = () => load(true, loadFolder);

// ---- what it looks like ----
const FILE_TABS = { files: "Files", overview: "Overview", settings: "Bucket settings", keys: "Keys", use: "Use from programs" };
function filesPage() {
  const right = F.tab === "keys" ? ME.auth && F.keys ? btn("news3key", "New key", "main") : "" : F.tab === "files" && F.writes ? btn("newbucket", "New bucket", F.bucket ? "" : "main") + (F.bucket ? btn("upload", "Upload files", "main") : "") : "";
  return head("Files", "Documents and images, stored beside the database. Programs use them with S3's protocol.", right)
    + `<div class="tabs" role="tablist">${Object.entries(FILE_TABS).map(([k, t]) => `<button type="button" role="tab" data-act="ftab" data-arg="${k}" aria-selected="${F.tab === k}">${t}</button>`).join("")}</div>`
    + { files: bucketPage, overview: storagePage, settings: bucketTab, keys: s3KeysPage, use: usePage }[F.tab]();
}
function bucketPage() {
  if (!F.bucket) return `<p>There are no buckets yet. A bucket holds files, as a folder on a disk does. ${F.writes ? "Make the first one here, or let a program do it." : "Your user may not make one."}</p>`;
  const pick = `<label class="pick">Bucket<select data-change="bucket">${F.buckets.map(b => `<option ${b.name === F.bucket ? "selected" : ""}>${esc(b.name)}</option>`).join("")}</select></label>`;
  const tree = `<nav class="tree" aria-label="Buckets"><div><h3 class="help">Buckets</h3>${F.buckets.map(b => `<button type="button" data-act="bucket" data-arg="${esc(b.name)}" title="${esc(b.name)}" ${b.name === F.bucket ? 'aria-current="true"' : ""}><span>${esc(b.name)}</span></button>`).join("")}</div></nav>`;
  const parts = F.folder.split("/").slice(0, -1), path = [F.bucket, ...parts].map((p, i, all) => i === all.length - 1 ? `<b>${esc(plain(p) || "/")}</b>` : btn("folder", esc(plain(p) || "/"), "link", parts.slice(0, i).map(p => p + "/").join(""))).join('<span class="help">/</span>');
  return `<div id="ups">${uploads()}</div>${pick}<div class="browse">${tree}<div class="col"><div class="head"><nav class="row path" aria-label="Folder">${path}</nav><div class="row">${F.writes ? btn("newfolder", "New folder") + (F.folder ? "" : btn("dropbucket", "Delete bucket", "danger")) : ""}</div></div>
<form class="find one" data-form="filefind"><label>Names that begin with<input name="find" value="${esc(F.find)}" spellcheck="false" autocomplete="off"></label><div class="row"><button>Find</button>${F.find ? btn("allfiles", "Clear") : ""}</div></form>
${F.wrong ? alert(esc(F.wrong)) : F.list ? fileTable() : '<p class="help">Loading.</p>'}</div></div>`;
}
function fileTable() {
  const { files, folders, next } = F.list, n = files.length + folders.length;
  const box = (key, name) => F.writes ? `<td class="box"><input type="checkbox" data-act="pickfile" data-arg="${esc(key)}" aria-label="Select ${esc(plain(name))}" ${F.picked.has(key) ? "checked" : ""}></td>` : "";
  const rows = folders.map(f => { const name = f.slice(F.folder.length); return `<tr data-act="folder" data-arg="${esc(f)}" tabindex="0">${box(f, name)}<td class="cut" title="${esc(plain(f))}"><b>${esc(plain(name))}</b></td><td class="help">Folder</td><td></td><td></td></tr>` })
    // (a file with the name of the folder itself: some programs make one, so that an empty folder can be seen)
    .concat(files.map(f => { const name = f.key.slice(F.folder.length) || "(the folder itself)"; return `<tr data-act="file" data-arg="${esc(f.key)}" tabindex="0">${box(f.key, name)}<td class="cut" title="${esc(plain(f.key))}">${esc(plain(name))}</td><td class="cut">${esc(f.type)}</td><td class="n">${size(f.size)}</td><td class="nowrap">${f.at.toLocaleString("en-GB", { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" })}</td></tr>` }));
  return `<div id="picked">${pickedBar()}</div>${table([...F.writes ? ['<span class="hidden">Select</span>'] : [], "Name", "Type", ">Size", "Stored"], rows, F.find ? "No name begins with that." : F.from.length ? "There are no more files." : "Nothing here yet.")}
<div class="head"><span class="help">${n ? `${n === 1 ? "1 entry" : `${num(n)} entries`}${next || F.from.length ? ` on page ${F.from.length + 1}` : ""}. ` : ""}${F.writes ? "Drop files or folders on this page to upload them here." : ""}</span>${next || F.from.length ? `<div class="row"><button type="button" data-act="filepage" data-arg="-1" ${F.from.length ? "" : "disabled"}>Previous</button><button type="button" data-act="filepage" data-arg="1" ${next ? "" : "disabled"}>Next</button></div>` : ""}</div>`;
}
const pickedBar = () => F.picked.size ? `<div class="row"><span>${num(F.picked.size)} selected</span>${btn("delfiles", "Delete", "small danger")}${btn("unpick", "Clear selection", "small")}</div>` : "";

const UPSTATE = { waits: () => '<span class="help">Waiting</span>', runs: u => `<span class="help">${u.size ? Math.floor(100 * u.sent / u.size) : 100}%</span>`, done: () => state("ok", "Stored"), failed: u => state("bad", esc(u.why)), stopped: () => '<span class="help">Stopped</span>' };
const upsOpen = () => F.ups.filter(u => u.state === "waits" || u.state === "runs");
const upRow = u => `<div class="up" data-up="${u.id}"><span class="cut" title="${esc(plain(`${u.bucket}/${u.key}`))}">${esc(plain(u.key))}</span><span>${size(u.size)}</span><span>${u.state === "runs" ? bar(u.size ? 100 * u.sent / u.size : 100) : ""}</span><span class="how">${UPSTATE[u.state](u)}</span>${u.state === "waits" || u.state === "runs" ? btn("stopup", "Stop", "small", u.id) : ""}</div>`;
/** Those on their way and those that failed come first: with thousands of files, the others only count. */
function uploads() {
  if (!F.ups.length) return "";
  const of = s => F.ups.filter(u => u.state === s), open = upsOpen().length, shown = [...of("runs"), ...of("failed"), ...of("waits"), ...of("stopped"), ...of("done").reverse()].slice(0, 6);
  return `<section class="ups"><div class="head"><h2>Uploads</h2><div class="row"><span class="help">${num(of("done").length)} of ${many(F.ups.length, "file")} stored${of("failed").length ? `, ${num(of("failed").length)} failed` : ""}</span>${open ? btn("stopups", "Stop all", "small") : btn("clearups", "Close", "small")}</div></div>${shown.map(upRow).join("")}</section>`;
}

// ---- uploading ----
const UPS_AT_ONCE = 3, LARGEST = 5 * 2 ** 30;
let upIds = 0;
/** Takes [name, File] pairs into the folder that is open. Asks first if that would replace files. */
async function addFiles(all) {
  const bucket = F.bucket, folder = F.folder, ups = all.map(([name, file]) => ({ id: ++upIds, bucket, key: folder + name, file, size: file.size, sent: 0, state: "waits" }));
  if (!ups.length) return;
  const old = [];
  for (let i = 0; i < ups.length; i += 1000) old.push(...(await askFiles("there", { bucket, keys: ups.slice(i, i + 1000).map(u => u.key) })).keys);
  const begin = () => {
    for (const u of ups) if (u.size > LARGEST) { u.state = "failed"; u.why = "Larger than 5 GB. Send it with a program, in parts." }
    if (!upsOpen().length) F.ups = [];
    F.ups.push(...ups); put("ups", uploads()); nextUploads();
  };
  if (!old.length) return begin();
  ask(old.length === 1 ? "Replace this file?" : `Replace ${num(old.length)} files?`, `<pre>${esc(old.slice(0, 10).map(plain).join("\n"))}${old.length > 10 ? `\nand ${num(old.length - 10)} more` : ""}</pre><p>${old.length === 1 ? "It is" : "They are"} in ${esc(bucket)} already. What is there now is lost.</p>`, "Replace", begin, "danger");
}
function nextUploads() {
  for (const u of F.ups) { if (F.ups.filter(u => u.state === "runs").length >= UPS_AT_ONCE) break; if (u.state === "waits") send(u) }
}
function send(u) {
  const r = u.request = new XMLHttpRequest(); // (fetch doesn't tell how much has been sent)
  const end = (state, why) => {
    Object.assign(u, { state, why, request: null, file: null });
    nextUploads(); put("ups", uploads());
    if (!upsOpen().length && F.ups.some(u => u.state === "done") && where() === "files" && F.tab === "files" && !dlg.open && side.hidden) newFolder();
  };
  u.state = "runs";
  r.open("POST", `/file?bucket=${encodeURIComponent(u.bucket)}&key=${encodeURIComponent(u.key)}&type=${encodeURIComponent(u.file.type)}`);
  r.setRequestHeader("Content-Type", "application/octet-stream");
  r.upload.onprogress = e => {
    u.sent = Math.min(e.loaded, u.size);
    const row = $(`[data-up="${u.id}"]`);
    if (row && u.size) { $(".bar", row).style.width = 100 * u.sent / u.size + "%"; $(".how", row).innerHTML = UPSTATE.runs(u) }
  };
  r.onload = () => r.status === 200 ? end("done") : end("failed", r.responseText || "The server refused it.");
  r.onerror = () => end("failed", "The connection ended before all was sent. If the server is running, its disk may be full, or the file changed meanwhile.");
  r.onabort = () => end("stopped");
  r.send(u.file);
  put("ups", uploads());
}
function stopUpload(u) { if (u.request) u.request.abort(); else if (u.state === "waits") u.state = "stopped" }
/** All files that were dropped, also those in folders, each with its path. */
async function dropped(items) {
  const all = [], walk = async (e, at) => {
    if (e.isFile) return void all.push([at + e.name, await new Promise((ok, no) => e.file(ok, no))]);
    const r = e.createReader();
    for (let part; (part = await new Promise((ok, no) => r.readEntries(ok, no))).length;) for (const x of part) await walk(x, at + e.name + "/");
  };
  // (all are asked for before the first wait: after it the browser gives none)
  for (const [e, f] of [...items].filter(i => i.kind === "file").map(i => [i.webkitGetAsEntry?.(), i.getAsFile()])) if (e) await walk(e, ""); else if (f) all.push([f.name, f]);
  return all;
}
const takesDrops = e => where() === "files" && e.dataTransfer?.types.includes("Files");
const mayDrop = () => F.tab === "files" && F.bucket && F.writes && !dlg.open;
document.addEventListener("dragover", e => { if (!takesDrops(e)) return; e.preventDefault(); e.dataTransfer.dropEffect = mayDrop() ? "copy" : "none"; if (mayDrop()) $("main").classList.add("drop") });
document.addEventListener("dragleave", e => { if (!e.relatedTarget) $("main")?.classList.remove("drop") });
document.addEventListener("drop", e => {
  if (!takesDrops(e)) return;
  e.preventDefault(); $("main").classList.remove("drop");
  if (mayDrop()) dropped(e.dataTransfer.items).then(addFiles).catch(e => say(e.message || "These files can't be read."));
});
addEventListener("beforeunload", e => { if (upsOpen().length) e.preventDefault() });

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
  return s3Off() + `<p class="help">A program signs its requests with a key. It may do only what you allow here.</p>` + table(["Key", "Id", "May", "Buckets", ">Requests", "Last used", "Ends", "State"], F.keys.map((k, i) => `<tr data-act="s3key" data-arg="${i}" tabindex="0"><td><b>${esc(plain(k.label || "Unnamed"))}</b></td><td class="mono">${esc(k.id)}</td><td>${[...new Set(k.access.map(a => S3_MAY[a.level]))].join("; ")}</td><td class="cut" title="${esc(k.access.map(s3Place).join("\n"))}">${esc(k.access.length > 2 ? many(k.access.length, "entry") : k.access.map(s3Place).join("; "))}</td><td class="n">${num(k.calls || 0)}</td><td>${k.last ? since(k.last) : "Not since the start"}</td><td>${k.expires ? day(k.expires) : "Never"}</td><td>${s3KeyState(k)}</td></tr>`), "There are no keys yet.");
}
const s3Row = (a = {}) => {
  const now = "bucket" in a ? a.bucket ?? "*" : "", names = F.buckets.map(b => b.name), known = now && now !== "*" && !names.includes(now) ? [now, ...names] : names;
  return `<div class="place keyplace"><label>Bucket<select name="place"><option value="">Choose</option><option value="*" ${now === "*" ? "selected" : ""}>All buckets, also later ones</option>${known.map(b => `<option value="${esc(b)}" ${b === now ? "selected" : ""}>${esc(b)}</option>`).join("")}</select></label><label>May<select name="level">${Object.entries(S3_MAY).map(([k, t]) => `<option value="${k}" ${a.level === k ? "selected" : ""}>${t}</option>`).join("")}</select></label>${btn("dropplace", "Remove", "small")}</div>`;
};
const s3Form = k => `<label>Name<input name="label" value="${esc(k.label || "")}" maxlength="80" placeholder="Website of the shop" autocomplete="off" required></label>
<div class="places"><h3>May use</h3>${(k.access || [{}]).map(s3Row).join("")}<div>${btn("adds3place", "Add another", "small")}</div></div>
<label>Or a bucket that isn't there yet<input name="newbucket" autocomplete="off" spellcheck="false" placeholder="photos"><span class="help">The key may do in it what is chosen in the first line above.</span></label>
<label>Key ends on<input type="date" name="expires" value="${k.expires ? k.expires.toISOString().slice(0, 10) : ""}"><span class="help">Leave it empty for a key that never ends.</span></label>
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
const LINK_TIMES = [[900, "15 minutes"], [3600, "1 hour"], [86400, "1 day"], [604800, "7 days"]];
const FILE_ACTS = {
  ftab: async a => { F.tab = a; await load(true, loadFiles); $("[role=tab][aria-selected=true]")?.focus() },
  bucket: a => { openBucket(a); newFolder() },
  folder: a => { openFolder(a); newFolder() },
  allfiles: () => { openFolder(F.folder); newFolder() },
  filepage: a => { if (+a < 0) F.from.pop(); else if (F.list?.next) F.from.push(F.list.next); else return; F.picked.clear(); F.list = { ...F.list, next: null }; newFolder() }, // a second click before the answer does nothing
  pickfile: (a, box) => { if (box.checked) F.picked.add(a); else F.picked.delete(a); put("picked", pickedBar()) },
  unpick: () => { F.picked.clear(); draw() },
  newbucket: () => ask("New bucket", `<label>Name<input name="bucket" autocomplete="off" spellcheck="false" placeholder="photos" required></label><p class="help">3 to 63 small letters, digits, dots and dashes. It can't be renamed later.</p>`, "Create bucket", async f => { const bucket = f.get("bucket").trim(); await askFiles("make", { bucket }); openBucket(bucket); await again(); say("Bucket created.") }),
  dropbucket: () => sure(`Delete bucket ${esc(F.bucket)}?`, "Only an empty bucket can be deleted. Keys that name it stay as they are.", F.bucket, "Delete bucket", async () => { await askFiles("drop", { bucket: F.bucket }); await again(); say("Bucket deleted.") }),
  newfolder: () => ask("New folder", `<label>Name<input name="folder" autocomplete="off" required></label><p class="help">It opens empty. It stays once you have uploaded a file to it.</p>`, "Open folder", async f => {
    const name = f.get("folder").trim().replace(/^\/+|\/+$/g, "");
    if (!name) throw Error("Give the folder a name.");
    openFolder(`${F.folder}${name}/`); await newFolder();
  }),
  upload: () => { const i = document.createElement("input"); i.type = "file"; i.multiple = true; i.onchange = () => addFiles([...i.files].map(f => [f.name, f])).catch(e => say(e.message)); i.click() },
  stopup: a => { stopUpload(F.ups.find(u => u.id === +a)); put("ups", uploads()) },
  stopups: () => { F.ups.filter(u => u.state === "waits").forEach(stopUpload); F.ups.forEach(stopUpload); put("ups", uploads()) },
  clearups: () => { F.ups = []; put("ups", "") },
  file: async (key, tr) => {
    const { file: f } = await askFiles("card", { bucket: F.bucket, key }), pairs = all => all.map(([k, v]) => `${esc(plain(k))}: ${esc(plain(v))}`).join("<br>");
    openSide(esc(plain(fileName(key))), `<div class="row"><a class="btn main" href="${esc(fileUrl(key))}" download>Download</a>${f.view === "pdf" ? `<a class="btn" href="${esc(fileUrl(key, "&view=1"))}" target="_blank" rel="noopener">Open</a>` : ""}${ME.s3Port ? btn("filelink", "Copy link", "", key) : ""}${F.writes ? btn("delfile", "Delete", "danger", key) : ""}</div>
${f.view === "image" && Number(f.size) <= 50e6 ? `<img class="preview" src="${esc(fileUrl(key, "&view=1"))}" alt="Preview of ${esc(plain(fileName(key)))}">` : ""}
${facts([["Place", esc(plain(`${F.bucket}/${key}`))], ["Size", `${size(f.size)}${Number(f.size) < 1000 ? "" : ` (${num(f.size)} bytes)`}`], ["Type", esc(f.type)], ["Stored", f.at.toLocaleString("en-GB")], ["ETag", `<code>${esc(f.etag)}</code>`], f.headers.length && ["Headers", pairs(f.headers)], f.meta.length && ["Said by the sender", pairs(f.meta)]])}
${ME.s3Port ? "" : '<p class="help">Links for others need the option --s3. The tab "Use from programs" says how.</p>'}`, tr);
  },
  delfile: key => ask("Delete this file?", `<pre>${esc(plain(key))}</pre><p>This can't be undone.</p>`, "Delete file", async () => { const r = await askFiles("remove", { bucket: F.bucket, keys: [key] }); F.picked.delete(key); await newFolder(); say(r.n ? "File deleted." : "It had been deleted already.") }, "danger"),
  delfiles: () => {
    const all = [...F.picked], folders = all.filter(k => F.list.folders.includes(k)), keys = all.filter(k => !folders.includes(k)), bucket = F.bucket;
    const text = `<pre>${esc(all.slice(0, 10).map(plain).join("\n"))}${all.length > 10 ? `\nand ${num(all.length - 10)} more` : ""}</pre>`, go = async () => {
      let n = 0;
      if (keys.length) n = (await askFiles("remove", { bucket, keys })).n;
      for (const prefix of folders) for (let l; (l = await askFiles("list", { bucket, prefix, flat: true })).files.length;) n += (await askFiles("remove", { bucket, keys: l.files.map(f => f.key) })).n;
      F.picked.clear(); await newFolder(); say(`${many(n, "file")} deleted.`);
    };
    if (folders.length) sure("Delete these?", `Everything in ${folders.length === 1 ? "this folder" : "these folders"} is deleted too. This can't be undone.</p>${text}<p>`, bucket, "Delete", go);
    else ask(`Delete ${many(keys.length, "file")}?`, `${text}<p>This can't be undone.</p>`, "Delete", go, "danger");
  },
  filelink: async key => {
    const bucket = F.bucket, keys = (await askS3Keys("list")).keys.filter(k => s3KeyOpen(k) && k.access.some(a => a.bucket == null || a.bucket === bucket));
    if (!keys.length) return ask("A link needs a key", `<p>A link is signed with a key that may read ${esc(bucket)}, and there is none. Make one in the tab Keys.</p>`, "Go to Keys", () => { FILE_ACTS.ftab("keys") });
    ask("Link to this file", `<p>Whoever has the link can get the file, without a sign-in, until it ends.</p><label>Holds for<select name="seconds">${LINK_TIMES.map(([s, t]) => `<option value="${s}" ${s === 3600 ? "selected" : ""}>${t}</option>`).join("")}</select></label><label>Signed with key<select name="id">${keys.map(k => `<option value="${esc(k.id)}">${esc(plain(k.label || k.id))}${k.from?.length ? " (only from some addresses)" : ""}</option>`).join("")}</select><span class="help">The link ends at once if this key is stopped, renewed or deleted.</span></label>`, "Make link", async f => {
      const url = s3Url(), r = await askFiles("link", { bucket, key, id: f.get("id"), seconds: +f.get("seconds"), host: url.replace(/^https?:\/\//, "") });
      ask("The link", `<p>It holds for ${LINK_TIMES.find(t => t[0] === +f.get("seconds"))[1]}.</p>${copy(url + r.link)}`, "Close", () => {});
      $(".end [data-act=cancel]", dlg).remove();
    });
  },
  news3key: () => ask("New key", s3Form({}), "Create key", async f => { const r = await askS3Keys("create", s3From(f)); await again(); showS3Key("The new key", r.id, r.secret) }),
  adds3place: (_, b) => b.parentNode.insertAdjacentHTML("beforebegin", s3Row()),
  s3key: (i, tr) => {
    const k = F.keys[i];
    openSide(esc(plain(k.label || "Unnamed")), `<div class="row">${btn("edits3key", "Change", "main", i)}${btn("stops3key", k.stopped ? "Start again" : "Stop", "", i)}${btn("renews3key", "New secret", "", i)}${btn("dels3key", "Delete", "danger", i)}</div>${k.renew ? alert("This key came back from a backup without its secret. Give it a new one before it can be used.", "warn") : ""}
<section><h3>Key id</h3>${copy(k.id)}</section>${facts([["State", s3KeyState(k)], ...k.access.map((a, n) => [n ? "" : "May use", `${esc(s3Place(a))}<br><span class="help">${S3_MAY[a.level]}</span>`]), k.from?.length && ["Addresses", esc(k.from.join(", "))], ["Requests", `${num(k.calls || 0)} since the server started`], ["Ends", k.expires ? day(k.expires) : "Never"], ["Made", `${day(k.created)} by ${esc(k.owner)}`]])}`, tr);
  },
  edits3key: i => { const k = F.keys[i]; ask(`Change ${esc(plain(k.label || k.id))}`, s3Form(k), "Save", async f => { await askS3Keys("update", { id: k.id, expires: null, ...s3From(f) }); await again(); say("Saved. It holds from the next request.") }) },
  stops3key: async i => { const k = F.keys[i]; await askS3Keys("update", { id: k.id, stopped: !k.stopped }); await again(); say(k.stopped ? "The key works again." : "Stopped. The next request is refused.") },
  renews3key: i => { const k = F.keys[i]; ask("Make a new secret?", `<p>The secret that ${esc(plain(k.label || k.id))} has now stops working at once, and so do links signed with it. The id and what it may do stay as they are.</p>`, "Make a new secret", async () => { const r = await askS3Keys("renew", { id: k.id }); await again(); showS3Key("The new secret", r.id || k.id, r.secret) }) },
  dels3key: i => { const k = F.keys[i], name = k.label || k.id; sure(`Delete key ${esc(plain(name))}?`, "Programs that use it are refused at once, and links signed with it end.", name, "Delete key", async () => { await askS3Keys("delete", { id: k.id }); await again(); say("Key deleted.") }) },
};
const FILE_FORMS = { filefind: f => { openFolder(F.folder); F.find = f.get("find"); return newFolder().then(() => $("[name=find]")?.focus({ preventScroll: true })) } };
