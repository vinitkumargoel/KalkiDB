"use strict";
// The page Sharding. A router (--configdb) is where a sharded cluster is managed: its shards, the balancer, and where each collection
// and database is. On any other server the page says what a sharded cluster is, and where to go.

(() => {
SIGNS.sharding ??= '<rect x="3" y="3" width="5" height="18" rx="1.5"/><rect x="9.5" y="3" width="5" height="18" rx="1.5"/><rect x="16" y="3" width="5" height="18" rx="1.5"/>';

/** The documents of a command's answer as Maps: a chunk's bounds go back to the server just as they came, so their fields keep their order and types. */
const rows = async (db, command) => answered(await api("look", { ...command, $db: db }, ["firstBatch"])).cursor.firstBatch;
/** A value as one text, to find a collection's chunks by its UUID. */
const key = v => show(v);
async function loadSharding() {
  await loadCluster();
  const ns = rest()[0], c = ns && D.sh.router && D.sh.colls.find(c => c.ns === ns);
  CH.ns = ns || "";
  if (!c) return void (D.sh.open = null);
  if (CH.of !== ns) Object.assign(CH, { of: ns, shard: "", picked: new Set(), on: -1, size: null, shown: SHOWN });
  // (as many as a map can show; of more, the table and the map show the first)
  const [chunks, zones] = await Promise.all([rows("config", { find: "chunks", filter: { uuid: c.uuid }, sort: { min: 1 }, limit: MOST_CHUNKS, batchSize: MOST_CHUNKS, singleBatch: true }), rows("config", { find: "tags", filter: { ns }, sort: { min: 1 }, batchSize: 1000, singleBatch: true })]);
  D.sh.open = { c, chunks, zones };
  CH.picked = new Set([...CH.picked].filter(id => chunks.some(x => show(x.get("min")) === id)));
  if (CH.on >= chunks.length) CH.on = -1;
}
async function loadCluster() {
  const hello = await look("admin", { hello: 1 });
  D.sh = { router: hello.msg === "isdbgrid" };
  if (!D.sh.router) {
    D.sh.argv = (await may(look("admin", { getCmdLineOpts: 1 })))?.argv || [];
    return;
  }
  const all = (find, more = {}) => rows("config", { find, batchSize: 10000, singleBatch: true, ...more });
  const [shards, balancer, colls, dbs, counts, sizes, disk, zones] = await Promise.all([look("admin", { listShards: 1 }).then(r => r.shards), may(look("admin", { balancerStatus: 1 })), may(all("collections", { sort: { _id: 1 } })), may(all("databases", { sort: { _id: 1 } })),
    may(rows("config", { aggregate: "chunks", pipeline: [{ $group: { _id: { u: "$uuid", s: "$shard" }, n: { $sum: 1 } } }], cursor: { batchSize: 10000 } })), may(rows("admin", { aggregate: 1, pipeline: [{ $shardedDataDistribution: {} }], cursor: { batchSize: 10000 } })), may(look("admin", { listDatabases: 1 })), may(all("tags", { sort: { ns: 1, min: 1 } }))]);
  const chunks = new Map();
  for (const c of counts || []) { const u = key(c.get("_id").get("u")); chunks.set(u, (chunks.get(u) || new Map()).set(c.get("_id").get("s"), Number(c.get("n")))) }
  const own = (disk?.databases || []).filter(d => !["admin", "config", "local"].includes(d.name));
  const docs = new Map((sizes || []).map(s => [s.get("ns"), new Map(s.get("shards").map(x => [x.get("shardName"), Number(x.get("numOwnedDocuments"))]))]));
  Object.assign(D.sh, {
    shards, balancer, zones: zones || [], sizes: disk ? own : null, dbs: (dbs || []).filter(d => d.get("_id") !== "config"),
    colls: (colls || []).filter(c => !c.get("unsplittable") && !c.get("_id").startsWith("config.")).map(c => ({ ns: c.get("_id"), uuid: c.get("uuid"), key: c.get("key"), unique: c.get("unique"), balanced: !c.get("noBalance"), chunks: chunks.get(key(c.get("uuid"))) || new Map(), docs: docs.get(c.get("_id")) })),
  });
}
const MOST_CHUNKS = 2000, SHOWN = 50;
/** The page of one collection: the shard whose chunks are listed, the chunk that is open, those that are picked by where they begin, and how many are shown. */
const CH = { ns: "", of: "", shard: "", on: -1, picked: new Set(), size: null, shown: SHOWN, busy: "" };
const total = m => [...m?.values() || []].reduce((a, b) => a + b, 0);
const balancing = () => D.sh.balancer?.mode !== "off";
const names = () => D.sh.shards.map(s => s._id);
/** Those that data may be moved to: not one that is being emptied. */
const targets = () => D.sh.shards.filter(s => !s.draining).map(s => s._id);
const chunksAt = id => D.sh.colls.reduce((n, c) => n + (c.chunks.get(id) || 0), 0);
const options = (all, not) => all.filter(s => s !== not).map(s => `<option value="${esc(s)}">${esc(s)}</option>`).join("");

// ---- the page ----
function elsewhere() {
  const argv = D.sh.argv, shard = argv.includes("--shardsvr"), config = argv.includes("--configsvr");
  const title = head("Sharding", "Spreads collections over several replica sets.");
  if (shard || config) return title + empty("sharding", shard ? "This server is a shard" : "This server keeps the cluster's settings", "A sharded cluster is managed at a router. Open the dashboard of one of its routers, the servers started with --configdb.");
  return title + blank("sharding", "This server is not part of a sharded cluster", "Shard when one replica set can no longer hold the data or take the writes. A cluster has config servers, two or more shards, and routers that programs connect to.", "", [
    ["Start the config servers", "A replica set of their own. Begin it with <code>rs.initiate()</code>.", "kalkidb --configsvr --replSet config --port 27019 --dbpath /data/config"],
    ["Start each shard", "One replica set for each. Begin it in the same way.", "kalkidb --shardsvr --replSet a --port 27018 --dbpath /data/a"],
    ["Start a router", "Then open its dashboard, at this page, and add the shards there.", "kalkidb --configdb config/localhost:27019 --port 27017"]]);
}
/** The colour of a shard is the same wherever it is shown. Those after the fifth share one. */
const hue = id => { const i = names().indexOf(id); return i >= 0 && i < 5 ? i : 5 };
const dot = id => `<i class="y-dot c${hue(id)}" aria-hidden="true"></i>`;
/** Bytes on a shard, of all databases. null: this user may not see it. */
const bytesAt = id => D.sh.sizes && D.sh.sizes.reduce((n, d) => n + Number(d.shards?.[id] || 0), 0);
/** What each shard has of something, as one bar: `of` is shard to number. */
function spreadBar(of, unit) {
  const all = names().map(s => [s, of?.get(s) || 0]), sum = all.reduce((n, [, x]) => n + x, 0);
  if (!sum) return '<span class="help">–</span>';
  return `<span class="y-spread" role="img" aria-label="${all.map(([s, x]) => `${esc(s)}: ${num(x)} ${unit}`).join(", ")}">${all.filter(([, x]) => x).map(([s, x]) => `<span class="c${hue(s)}" data-width="${100 * x / sum}" data-tip="${esc(s)}: ${num(x)} ${unit}"></span>`).join("")}</span>`;
}
function shardTable() {
  const most = Math.max(1, ...names().map(s => bytesAt(s) || 0)), all = names().reduce((n, s) => n + (bytesAt(s) || 0), 0);
  return table(["Shard", "State", ...D.sh.sizes ? ["Data"] : [], ">Chunks", "Zones", ""], D.sh.shards.map(s => {
    const [set, hosts = ""] = s.host.split("/"), bytes = bytesAt(s._id);
    return `<tr><td><span class="y-name">${dot(s._id)}<span><b>${esc(s._id)}</b><span class="help mono">${set !== s._id ? esc(set) + ": " : ""}${esc(hosts.split(",").join(", "))}</span></span></span></td><td>${s.draining ? state("warn", "Draining") : state("ok", "In use")}</td>${bytes == null ? "" : `<td><span class="y-share"><span><b>${size(bytes)}</b> <span class="help">${percent(all ? 100 * bytes / all : 0)}</span></span><span class="y-track"><span class="c${hue(s._id)}" data-width="${100 * bytes / most}"></span></span></span></td>`}<td class="n">${num(chunksAt(s._id))}</td><td>${(s.tags || []).map(t => `<span class="tag">${esc(t)}</span>`).join(" ") || '<span class="help">None</span>'}</td><td class="y-end">${menuBtn([
      s.draining && { text: "Check or finish removal", act: "shfinish", arg: s._id, sign: "refresh" }, { text: "Add to a zone", act: "shzone", arg: s._id, sign: "plus" }, ...(s.tags || []).map(t => ({ text: `Take out of zone ${esc(t)}`, act: "shunzone", arg: `${s._id}\n${t}`, sign: "close" })),
      ...s.draining ? [] : ["-", { text: "Remove shard", act: "shdrain", arg: s._id, sign: "trash", danger: true }]], { name: `Actions for ${esc(s._id)}` })}</td></tr>`;
  }), "No shards yet. Add one, and collections can be spread over it.");
}
function collTable() {
  return table(["Collection", "Shard key", "Documents per shard", ">Documents", ">Chunks", "Balancing"], D.sh.colls.map(c => `<tr data-act="shcoll" data-arg="${esc(c.ns)}" tabindex="0"><td><a href="${esc(hrefTo("sharding", c.ns))}"><b>${esc(c.ns)}</b></a></td><td class="mono">${esc(show(c.key))}${c.unique ? ' <span class="tag">unique</span>' : ""}</td><td class="y-wide">${spreadBar(c.docs, "documents")}</td><td class="n">${c.docs ? num(total(c.docs)) : "–"}</td><td class="n">${num(total(c.chunks))}</td><td>${c.balanced ? state("ok", "On") : state("warn", "Off")}</td></tr>`));
}
const dbTable = () => table(["Database", "Home shard", ...D.sh.sizes ? [">Data"] : [], ""], D.sh.dbs.map(d => { const id = d.get("_id"), bytes = D.sh.sizes?.find(x => x.name === id)?.sizeOnDisk; return `<tr><td><b>${esc(id)}</b></td><td><span class="named">${dot(d.get("primary"))}${esc(d.get("primary"))}</span></td>${D.sh.sizes ? `<td class="n">${bytes == null ? "–" : size(bytes)}</td>` : ""}<td class="y-end">${names().length > 1 ? menuBtn([{ text: "Move to another shard", act: "shmovedb", arg: id, sign: "arrow" }], { name: `Actions for ${esc(id)}` }) : ""}</td></tr>` }), "No database yet.");
/** Zones with the shards that are in each, and how many ranges of collections are kept there. */
function zoneList() {
  const all = [...new Set([...D.sh.shards.flatMap(s => s.tags || []), ...D.sh.zones.map(z => z.get("tag"))])].sort();
  if (!all.length) return '<p class="help">None. A zone keeps a range of a collection on the shards that you choose, such as those in one country. Add a shard to one in its menu.</p>';
  return `<div class="settings-list y-pairs">${all.map(z => { const on = D.sh.shards.filter(s => s.tags?.includes(z)), ranges = D.sh.zones.filter(r => r.get("tag") === z), of = [...new Set(ranges.map(r => r.get("ns")))]; return setting(esc(z), ranges.length ? `${many(ranges.length, "range")} of ${of.map(esc).join(", ")}` : "No range yet. Add one on the page of a collection.", on.map(s => `<span class="named">${dot(s._id)}${esc(s._id)}</span>`).join(" ") || state("warn", "No shard")) }).join("")}</div>`;
}
/** How evenly the data lies, in words. Little data is always fine. */
function evenness() {
  const all = names().filter(id => !D.sh.shards.find(s => s._id === id).draining).map(id => [id, bytesAt(id) || 0]).sort((a, b) => b[1] - a[1]), sum = all.reduce((n, [, b]) => n + b, 0);
  return !D.sh.sizes || !sum ? "" : all.length < 2 ? "on one shard" : `${percent(100 * all[0][1] / sum)} of it on ${esc(all[0][0])}`;
}
function sharding() {
  const s = D.sh;
  if (!s?.router) return s ? elsewhere() : "";
  if (CH.ns) return collPage();
  const draining = s.shards.filter(x => x.draining).length, on = balancing(), bytes = s.sizes?.reduce((n, d) => n + Number(d.sizeOnDisk), 0);
  const title = head("Sharding", "This router spreads collections over the shards.", btn("reload", "Refresh") + btn("shadd", sign("plus") + "Add shard", "main"));
  if (!s.shards.length) return title + blank("sharding", "No shards yet", "A shard is a replica set that holds a part of the data. Two or more make sharding worth while.", "", [["Start a server as a shard", "One replica set for each shard.", "kalkidb --shardsvr --replSet a --port 27018 --dbpath /data/a"], ["Begin its set", "In mongosh on that server.", "rs.initiate()"], ["Add it here", "Choose Add shard, and give its set and address.", ""]]);
  return title + `<div id="sh-removals" class="y-stack">${removals()}</div>`
    + `<div class="tiles strip y-four">${[["Shards", num(s.shards.length), draining ? `${num(draining)} draining` : "all in use"], bytes != null && ["Data", size(bytes), evenness()], ["Sharded collections", num(s.colls.length), `of ${many(s.dbs.length, "database")}`], ["Chunks", num(s.colls.reduce((n, c) => n + total(c.chunks), 0)), on ? s.balancer?.inBalancerRound ? "being moved now" : "kept even by the balancer" : "stay where they are"]].filter(Boolean).map(a => tile(...a)).join("")}</div>`
    + card("Shards", shardTable())
    + card("Sharded collections", s.colls.length ? collTable() : empty("collections", "No collection is sharded yet", "Until then, each lies as a whole on the home shard of its database.", btn("shshard", "Shard a collection")), { right: s.colls.length ? `<span class="y-legend">${names().slice(0, 5).map(n => `<span>${dot(n)}${esc(n)}</span>`).join("")}${names().length > 5 ? `<span><i class="y-dot c5"></i>Others</span>` : ""}</span>${btn("shshard", "Shard a collection", "small")}` : "" })
    + `<div class="two">${card("Databases", dbTable(), { help: "Collections that aren't sharded lie on the home shard." })}<div class="y-stack">${card("Balancer", toggle("balancer", on, "Move chunks by itself", "It evens out the shards, follows zones and empties a shard that is removed. Turning it off waits for the move under way.", 'value="1" data-change="shbalance"'))}${card("Zones", zoneList())}</div></div>`;
}

// ---- one collection ----
const bound = v => `<code>${esc(show(v))}</code>`;
/** An end of a range without the braces, and in words where the key has no end. */
const edge = v => v instanceof Map ? [...v.values()].every(x => /^MinKey/.test(show(x))) ? "the beginning" : [...v.values()].every(x => /^MaxKey/.test(show(x))) ? "the end" : [...v.values()].map(x => show(x)).join(", ") : show(v);
const rangeText = x => { const a = edge(x.get("min")), b = edge(x.get("max")), m = (t, w) => t === w ? w : `<code>${esc(t)}</code>`; return a === "the beginning" && b === "the end" ? "All of it" : `${a === "the beginning" ? "From the beginning" : m(a)} to ${m(b, "the end")}` };
const idOf = x => show(x.get("min"));
/** The zone that a chunk lies in, by where it begins. The ranges come in the order of the key, as the chunks do. */
const zoneOf = i => { const { chunks, zones } = D.sh.open, at = id => chunks.findIndex(x => show(x.get("min")) === id); return zones.find(z => { const from = at(show(z.get("min"))), to = at(show(z.get("max"))); return from >= 0 && i >= from && (to < 0 ? /MaxKey/.test(show(z.get("max"))) || i === from : i < to) }) };
/** One lane for each shard, and the chunks in the order of the key from left to right. Each can be selected. */
function chunkMap() {
  const { chunks } = D.sh.open, lanes = names(), n = chunks.length, zoned = chunks.map((_, i) => zoneOf(i));
  const marks = []; zoned.forEach((z, i) => { if (!z) return; const last = marks.at(-1); if (last && last.z === z) last.n++; else marks.push({ z, i, n: 1 }) });
  return `<div class="y-map" role="group" aria-label="Chunks by shard, in the order of the key">${marks.length ? `<span class="y-lane-name help">Zone</span><svg class="y-zones" viewBox="0 0 ${n} 10" preserveAspectRatio="none" aria-hidden="true">${marks.map(m => `<rect x="${m.i}" width="${m.n}" height="10" data-tip="${esc(m.z.get("tag"))}"/>`).join("")}</svg>` : ""}${lanes.map(s => `<span class="y-lane-name">${dot(s)}${esc(s)}</span><svg class="y-lane" viewBox="0 0 ${n} 10" preserveAspectRatio="none" data-lane="${esc(s)}" aria-hidden="true"><rect class="none" width="${n}" height="10"/>${chunks.map((x, i) => x.get("shard") === s ? `<rect class="c${hue(s)} ${CH.on === i ? "on" : ""}" data-chunk="${i}" x="${i + (n < 60 ? .04 : 0)}" width="${n < 60 ? .92 : 1}" height="10"/>` : "").join("")}</svg>`).join("")}
<span></span><div class="y-ticks" aria-hidden="true"><span>${esc(edge(chunks[0]?.get("min")))}</span><span>${esc(n < total(D.sh.open.c.chunks) ? edge(chunks.at(-1).get("max")) : "the end")}</span></div></div>`;
}
const chunkActions = i => { const { chunks } = D.sh.open, x = chunks[i], next = chunks[i + 1]; return [names().length > 1 && { text: "Move to another shard", act: "shmove", arg: i, sign: "arrow" }, { text: "Split", act: "shsplit", arg: i, sign: "both" }, next?.get("shard") === x.get("shard") && { text: "Merge with the next", act: "shmerge", arg: i, sign: "plus" }].filter(Boolean) };
/** The chunk that is selected in the map. */
function chunkOpen() {
  const x = D.sh.open.chunks[CH.on]; if (!x) return `<p class="help">Select a chunk in the map to see what it holds, to move it or to split it.</p>`;
  const z = zoneOf(CH.on), d = CH.size;
  return `<div class="y-chunk"><div><h3>${rangeText(x)}</h3><p class="help">${dot(x.get("shard"))} On shard ${esc(x.get("shard"))}${z ? `, in zone ${esc(z.get("tag"))}` : ""}${d ? d.n == null ? "" : `. About ${many(d.n, "document")}, ${size(d.bytes)}` : ". Counting…"}</p></div><div class="row">${chunkActions(CH.on).map(a => btn(a.act, a.text, "small", a.arg)).join("")}${signBtn("shchunk", "close", "Select none", -1, "ghost small")}</div></div>`;
}
function chunkTable() {
  const { chunks, c } = D.sh.open, all = chunks.map((x, i) => [x, i]).filter(([x]) => !CH.shard || x.get("shard") === CH.shard), shown = all.slice(0, CH.shown), every = shown.length && shown.every(([x]) => CH.picked.has(idOf(x)));
  return `<div class="seg" role="group" aria-label="Shard">${["", ...names()].map(s => `<button type="button" data-act="shlane" data-arg="${esc(s)}" aria-pressed="${CH.shard === s}">${s ? `${dot(s)} ${esc(s)}` : "All"} <span class="help">${num(s ? c.chunks.get(s) || 0 : total(c.chunks))}</span></button>`).join("")}</div>
${table([names().length > 1 ? `<th class="y-tick"><input type="checkbox" id="shpickall" aria-label="Select all that are shown" ${every ? "checked" : ""}></th>` : "", "Range", "Shard", "Zone", ""].slice(names().length > 1 ? 0 : 1), shown.map(([x, i]) => `<tr class="${CH.on === i ? "on" : ""}">${names().length > 1 ? `<td class="y-tick"><input type="checkbox" data-pickchunk="${i}" aria-label="Select this chunk" ${CH.picked.has(idOf(x)) ? "checked" : ""}></td>` : ""}<td class="y-path"><span>${rangeText(x)}</span></td><td><span class="named">${dot(x.get("shard"))}${esc(x.get("shard"))}</span></td><td>${zoneOf(i) ? `<span class="tag">${esc(zoneOf(i).get("tag"))}</span>` : '<span class="help">–</span>'}</td><td class="y-end">${menuBtn(chunkActions(i), { name: "Actions for this chunk" })}</td></tr>`), "No chunk on this shard.")}
${all.length > shown.length ? `<div>${btn("shmore", `Show ${num(Math.min(SHOWN * 4, all.length - shown.length))} more`, "small")}</div>` : ""}${total(c.chunks) > chunks.length ? `<p class="help">The map and the list show the first ${num(chunks.length)} of ${num(total(c.chunks))} chunks.</p>` : ""}`;
}
const chunkBar = () => pickBar(CH.picked.size, "chunk", names().length > 1 ? btn("shmovemany", "Move", "") : "", "shpicknone");
const collHead = c => head(esc(c.ns), `Shard key <code>${esc(show(c.key))}</code>${c.unique ? ", unique" : ""}`, btn("reload", "Refresh") + `<a class="btn" href="${esc(hrefTo("collections", ...refs(c.ns)))}">Open documents</a>` + menuBtn([{ text: "Merge small chunks", act: "shmergeall", sign: "plus" }, { text: "Add a zone range", act: "shrange", sign: "plus" }], { text: "More" }));
function collPage() {
  const c = D.sh.open?.c;
  if (!c) return head("Sharding") + empty("sharding", `${esc(CH.ns)} isn't sharded`, "It may have been deleted, or its name is another.", '<a class="btn" href="#sharding">All sharded collections</a>');
  const { zones } = D.sh.open, docs = total(c.docs), top = c.docs && docs ? [...c.docs].sort((a, b) => b[1] - a[1])[0] : null, even = names().length ? 100 / names().length : 100, share = top && 100 * top[1] / docs, n = total(c.chunks);
  const worry = !c.balanced ? ["info", "Its chunks stay where they are", "Balancing is off for this collection."] : !balancing() ? ["warn", "The balancer is off", "No collection is evened out until it is on again."] : top && docs > 1000 && share > even * 2 && names().length > 1 ? ["warn", `${esc(top[0])} has ${percent(share)} of the documents`, n < names().length * 2 ? "There are too few chunks to spread them. Split the largest one." : "The balancer moves chunks when there is much more data. You can move some by hand."] : ["ok", "Spread as it should be", top ? `The fullest shard, ${esc(top[0])}, has ${percent(share)} of ${many(docs, "document")}.` : ""];
  return collHead(c) + `<section><div class="y-verdict is-${worry[0]}"><span class="y-sign">${icon(worry[0])}</span><div><h2>${worry[1]}</h2><p class="help">${worry[2]}</p></div></div>
<div class="y-facts">${names().slice(0, 8).map(s => `<div><span class="help">${dot(s)} ${esc(s)}</span><b>${c.docs ? many(c.docs.get(s) || 0, "document") : many(c.chunks.get(s) || 0, "chunk")}</b></div>`).join("")}</div>${toggle("collbalance", c.balanced, "Balance this collection", "Off keeps its chunks where they are.", 'value="1" data-change="shcollbal"')}</section>`
    + card(many(n, "chunk"), `<div id="sh-map">${chunkMap()}</div><div id="sh-on" role="status">${chunkOpen()}</div>`, { help: "A chunk is a range of the shard key, kept on one shard. Left to right is the order of the key." })
    + card("All chunks", `<div id="sh-table" class="y-stack">${chunkTable()}</div>`)
    + card("Zone ranges", zones.length ? `<div class="settings-list y-pairs">${zones.map((z, j) => setting(rangeText(z), `Kept in zone ${esc(z.get("tag"))}`, signBtn("shunrange", "trash", "Remove range", j, "ghost small"))).join("")}</div>` : '<p class="help">None. A range keeps part of the collection on the shards of a zone, such as the customers of one country.</p>', { right: btn("shrange", "Add range", "small") })
    + `<div id="sh-bar" class="y-bar">${chunkBar()}</div>`;
}
const seeChunks = () => { put("sh-map", chunkMap()); put("sh-on", chunkOpen()); put("sh-table", chunkTable()); put("sh-bar", chunkBar()) };
/** Opens a chunk below the map, and asks its shard how much is in it. */
async function openChunk(i) {
  CH.on = +i; CH.size = null; seeChunks();
  const x = D.sh.open.chunks[CH.on]; if (!x) return;
  const c = D.sh.open.c, r = await may(answersOf(refs(c.ns)[0], { dataSize: c.ns, keyPattern: c.key, min: x.get("min"), max: x.get("max"), estimate: true }));
  if (D.sh.open?.chunks[CH.on] !== x) return;
  CH.size = r ? { n: Number(r.numObjects), bytes: Number(r.size) } : {}; put("sh-on", chunkOpen());
}
const answersOf = (db, command) => look(db, command);
document.addEventListener("click", e => { const x = e.target.closest?.("[data-chunk]"); if (x && D.sh?.open) openChunk(x.dataset.chunk) });
document.addEventListener("change", e => {
  const { chunks } = D.sh?.open || {}; if (!chunks) return;
  const set = (i, on) => on ? CH.picked.add(idOf(chunks[i])) : CH.picked.delete(idOf(chunks[i]));
  if (e.target.id === "shpickall") { $$("[data-pickchunk]").forEach(b => set(b.dataset.pickchunk, e.target.checked)); seeChunks() }
  else if (e.target.dataset?.pickchunk) { const i = e.target.dataset.pickchunk; set(i, e.target.checked); seeChunks(); $(`[data-pickchunk="${i}"]`)?.focus({ preventScroll: true }) }
});

// ---- choosing a shard key ----
/** What is known of the collection that is to be sharded: a sample of its documents, its indexes and what is typed. */
const KEY = { ns: "", docs: null, indexes: [], text: "", unique: false, all: [] };
const SAMPLE_KEYS = 2000;
const field = (d, path) => path.split(".").reduce((v, k) => v instanceof Map ? v.get(k) : undefined, d);
async function sampleFor(ns) {
  const [db, coll] = refs(ns); Object.assign(KEY, { ns, docs: null, indexes: [], count: 0 });
  const [docs, indexes, n] = await Promise.all([may(rows(db, { aggregate: coll, pipeline: [{ $sample: { size: SAMPLE_KEYS } }], cursor: { batchSize: SAMPLE_KEYS }, maxTimeMS: 10000 })), may(rows(db, { listIndexes: coll, cursor: {} })), may(look(db, { count: coll }))]);
  if (KEY.ns !== ns) return;
  Object.assign(KEY, { docs: docs || [], indexes: indexes || [], count: Number(n?.n || 0) });
}
/** How a key would spread the sample: what is good of it and what is not, as checks, and the worst of them. */
function rateKey(key) {
  const docs = KEY.docs, fields = [...key], n = docs.length;
  if (!n) return { worst: "info", all: [{ kind: "info", title: "There are no documents to look at yet", help: "Choose a field that every document has, with many different values." }] };
  const all = [], times = new Map(); let none = 0;
  for (const d of docs) { const v = fields.map(([f]) => field(d, f)); if (v.some(x => x === undefined)) none++; const k = v.map(x => x === undefined ? "missing" : show(x)).join(", "); times.set(k, (times.get(k) || 0) + 1) }
  const [most, often] = [...times].sort((a, b) => b[1] - a[1])[0], share = 100 * often / n, names_ = fields.map(f => f[0]).join(" and "), hashed = fields.some(([, v]) => v === "hashed"), few = times.size < 20 && times.size < n / 2;
  if (none === n) return { worst: "bad", all: [{ kind: "bad", title: `No document has ${esc(names_)}`, help: "All of them would lie in one chunk." }] };
  all.push(few ? { kind: "bad", title: `Only ${many(times.size, "different value")}`, help: "A chunk can't be smaller than one value, so the data can't spread further than that." } : { kind: "ok", title: times.size > n * .95 ? "Nearly every document has its own value" : `${num(times.size)} different values in ${many(n, "document")}`, help: "Enough to split into many chunks." });
  if (often > 2 && share >= 5) all.push({ kind: share > 20 ? "bad" : "warn", title: `${percent(share)} of the documents have the same value`, help: `<code>${esc(most.slice(0, 80))}</code> can't be split, and lies on one shard.` });
  if (none) all.push({ kind: "warn", title: `${percent(100 * none / n)} of the documents lack it`, help: "They all count as the same value, and lie together." });
  const first = docs.map(d => field(d, fields[0][0])).filter(v => v !== undefined), rising = first.length && first.filter(v => v instanceof Date || v instanceof Id).length > first.length * .9;
  if (rising && fields[0][1] !== "hashed") all.push({ kind: "warn", title: "New documents all go to one shard", help: `${esc(fields[0][0])} grows with time, so the newest lie together. <code>"hashed"</code> spreads them.` });
  all.push({ kind: "info", title: `Queries that name ${esc(fields[0][0])} ask one shard`, help: hashed ? "Those for a range of it, and all others, ask every shard." : "Those for a range of it ask few. All others ask every shard." });
  return { worst: ["bad", "warn", "ok"].find(k => all.some(c => c.kind === k)), all };
}
/** Keys to choose from: the fields of the sample that spread it best. */
function suggestions() {
  const seen = new Map();
  for (const d of KEY.docs || []) for (const [k, v] of d) if (!(v instanceof Map) && !Array.isArray(v) && v !== null && typeof v !== "boolean" && !(v instanceof Raw) && !(v instanceof Decimal) && !(typeof v === "string" && v.length > 40) && !/\./.test(typeof v === "string" ? "" : v instanceof Date || v instanceof Id ? "" : show(v).replace(/\.0$/, ""))) seen.set(k, (seen.get(k) || 0) + 1);
  const rank = { ok: 0, info: 1, warn: 2, bad: 3 };
  return [...seen].filter(([, n]) => n > KEY.docs.length / 2).slice(0, 40).map(([k]) => { const plain_ = new Map([[k, 1]]), a = rateKey(plain_); if (!a.all.some(c => /go to one shard/.test(c.title))) return { key: plain_, rate: a }; const h = new Map([[k, "hashed"]]); return { key: h, rate: rateKey(h) } })
    .map(x => ({ ...x, distinct: new Set(KEY.docs.map(d => show(field(d, [...x.key.keys()][0]) ?? null))).size })).sort((a, b) => rank[a.rate.worst] - rank[b.rate.worst] || /id$/i.test([...b.key.keys()][0]) - /id$/i.test([...a.key.keys()][0]) || ([...b.key.keys()][0] !== "_id") - ([...a.key.keys()][0] !== "_id") || b.distinct - a.distinct).slice(0, 4);
}
const keyOf = text => { const k = parseDoc(text, "A shard key"); if (!k.size) throw Error("Name one field or more."); for (const [f, v] of k) if (!(Number(v) === 1 || v === "hashed")) throw Error(`Give ${f} the value 1 or "hashed".`); return k };
/** Whether an index begins with the key, as sharding a collection that has documents needs. */
const hasIndex = key => KEY.indexes.some(x => { const have = [...x.get("key")].map(([k, v]) => `${k}:${v === "hashed" ? v : 1}`).join(), want = [...key].map(([k, v]) => `${k}:${v === "hashed" ? v : 1}`).join(); return have === want || have.startsWith(want + ",") });
const RATED = { ok: ["ok", "Good"], info: ["info", "Not known"], warn: ["warn", "Fair"], bad: ["bad", "Poor"] };
function keyStep() {
  if (!KEY.docs) return `<p class="help">Looking at some documents of ${esc(KEY.ns)}…</p>`;
  const all = suggestions();
  return `${all.length ? `<div><h4>Fields that could do</h4><div class="y-events">${all.map(s => { const t = show(s.key); return `<button type="button" data-act="shkey" data-arg="${esc(t)}" aria-pressed="${t === KEY.text}"><span><b class="mono">${esc(t)}</b><span class="help">${num(s.distinct)} different values in ${many(KEY.docs.length, "document")}</span></span>${state(...RATED[s.rate.worst])}</button>` }).join("")}</div></div>` : ""}
<label>Shard key<input name="key" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder='{ customerId: "hashed" }' value="${esc(KEY.text)}" required><span class="help">1 keeps ranges together, "hashed" spreads them evenly. Several fields can be one key.</span></label><div id="sh-rate" role="status"></div>${toggle("unique", KEY.unique, "Values of the key are unique", "Two documents with the same value are refused. Not for a hashed key.")}`;
}
function seeRate() {
  const e = $("#sh-rate", dlg); if (!e) return;
  let html = ""; if (KEY.text.trim()) try { html = checks(rateKey(keyOf(KEY.text)).all) } catch (x) { html = `<p class="help">${esc(x.message)}</p>` }
  e.innerHTML = html; $$("[data-act=shkey]", dlg).forEach(b => b.setAttribute("aria-pressed", b.dataset.arg === KEY.text));
}
document.addEventListener("input", e => { if (e.target.name === "key" && $("#sh-rate", dlg)) { KEY.text = e.target.value; seeRate() } if (e.target.name === "unique" && $("#sh-rate", dlg)) KEY.unique = e.target.checked });
/** The collections that could be sharded, for the list of the first step. */
async function unsharded() {
  await may(loadNames());
  const dbs = D.dbs.filter(d => !HIDDEN.has(d)).slice(0, 30), all = await Promise.all(dbs.map(async db => (await may(list(db, { listCollections: 1, nameOnly: true, cursor: { batchSize: 1000 } })) || []).filter(c => c.type === "collection" && !c.name.startsWith("system.")).map(c => `${db}.${c.name}`)));
  return all.flat().filter(ns => !D.sh.colls.some(c => c.ns === ns)).sort();
}
function shardGuide() {
  Object.assign(KEY, { ns: "", docs: null, text: "", unique: false });
  guide("Shard a collection", [
    { name: "Collection", title: "Which collection?", help: "Shard one that has grown too large, or that takes too many writes for one server.", html: `<div id="sh-colls"></div><label>Collection<input name="ns" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="shop.orders" required><span class="help">Database, a dot, and collection. One that isn't there yet is made.</span></label>`,
      check: f => { const ns = f.get("ns").trim(); if (!/^[^.]+\..+$/.test(ns)) throw Error("Give the database, a dot, and the collection."); if (D.sh.colls.some(c => c.ns === ns)) throw Error(`${ns} is sharded already.`) } },
    { name: "Shard key", title: "By which field?", help: "The key decides where each document lies. To change it later, the whole collection is written anew.", html: f => { const ns = f.get("ns").trim(); if (KEY.ns !== ns) { KEY.text = ""; sampleFor(ns).then(() => { const e = $('[data-step="1"] .fields', dlg); if (e && KEY.ns === ns) { e.innerHTML = keyStep(); finish(e); seeRate(); $("[name=key]", e).focus({ preventScroll: true }) } }) } else setTimeout(seeRate); return keyStep() },
      check: f => { if (!KEY.docs) throw Error("Wait until the documents have been looked at."); const k = keyOf(f.get("key")); if (f.has("unique") && [...k.values()].includes("hashed")) throw Error("A hashed key can't be unique.") } },
    { name: "Check", title: "Is this right?", html: () => { const k = keyOf(KEY.text), rate = rateKey(k), needs = KEY.count && !hasIndex(k); return `${facts([["Collection", `<b>${esc(KEY.ns)}</b>, ${KEY.count ? many(KEY.count, "document") : "empty"}`], ["Shard key", `<code>${esc(show(k))}</code>${KEY.unique ? ", unique" : ""}`], ["Spreads over", names().map(s => `<span class="named">${dot(s)}${esc(s)}</span>`).join(" &nbsp; ")]])}
${rate.worst === "bad" ? alert("<b>This key won't spread the data well.</b> Go back and choose another, unless you know better.", "warn") : ""}${checks([needs ? { kind: "info", title: "An index on the key is made first", help: "The collection has none yet. Writes go on meanwhile." } : { kind: "ok", title: KEY.count ? "There is an index on the key" : "The index comes with the collection", help: "" }, { kind: "info", title: names().length > 1 ? balancing() ? "The balancer then moves chunks to the other shards" : "The balancer is off, so nothing moves yet" : "There is one shard, so nothing moves yet", help: names().length > 1 ? "That takes time and load, and the collection stays in use." : "Add another shard, and the data spreads over both." }])}` } },
  ], "Shard", async () => {
    const k = keyOf(KEY.text), ns = KEY.ns, [db, coll] = refs(ns);
    if (KEY.count && !hasIndex(k)) await cmd(db, { createIndexes: coll, indexes: [{ key: k, name: [...k].map(([f, v]) => `${f}_${v}`).join("_") }] });
    await run({ shardCollection: ns, key: k, unique: KEY.unique });
    await refresh(`${ns} is sharded.`);
  });
  unsharded().then(all => { const e = $("#sh-colls", dlg); if (e && all.length) e.innerHTML = `<h4>Not sharded yet</h4><div class="y-events">${all.slice(0, 8).map(ns => `<button type="button" data-act="shpickns" data-arg="${esc(ns)}" aria-pressed="false"><b>${esc(ns)}</b><span class="help">${esc((D.sh.dbs.find(d => d.get("_id") === refs(ns)[0])?.get("primary") || "").replace(/^/, "On "))}</span></button>`).join("")}</div>${all.length > 8 ? `<p class="help">And ${num(all.length - 8)} more. Type the name below.</p>` : ""}` });
}

// ---- removing a shard ----
/** Where the removal of a shard stands: three steps, of which a person does the second and the third. */
function removals() {
  return D.sh.shards.filter(s => s.draining).map(s => {
    const id = s._id, left = chunksAt(id), key_ = `drain-${id}`, most = Math.max(left, +kept(key_) || 0), homes = D.sh.dbs.filter(d => d.get("primary") === id).map(d => d.get("_id")), done = !left && !homes.length;
    kept(key_, String(most));
    return card(`Removing shard ${esc(id)}`, stepList([
      { title: left ? `The balancer moves its chunks: ${num(left)} left` : "Its chunks have moved", help: left ? balancing() ? "By itself, one after another." : "" : "", body: left ? `${meter(most ? 100 * (most - left) / most : 0)}${balancing() ? "" : alert("<b>The balancer is off, so nothing moves.</b> Turn it on below.", "warn")}` : "" },
      { title: homes.length ? `Move ${many(homes.length, "database")} to another shard` : "No database has its home there", help: homes.length ? "Their collections that aren't sharded lie here. Writes to them wait while they move." : "", body: homes.length ? `<div class="settings-list y-pairs">${homes.map(d => setting(esc(d), D.sh.sizes ? size(D.sh.sizes.find(x => x.name === d)?.sizeOnDisk || 0) : "", btn("shmovedb", "Move", "small", d))).join("")}</div>` : "" },
      { title: "Finish", help: done ? "Nothing is left on it. Afterwards, you can stop its servers." : "When the two steps above are done.", body: `<div>${btn("shfinish", "Finish removal", done ? "main small" : "small", id).replace("<button", done ? "<button" : "<button disabled")}</div>` }]), { cls: "y-removal", right: state(done ? "ok" : "info", done ? "Ready" : "Under way") });
  }).join("");
}
/** After a change: the page is loaded again. */
async function refresh(text) { await again(); say(text) }
const run = c => cmd("admin", c);

Object.assign(ACT, {
  shadd: () => ask("Add shard", `<p>Start its servers with <code>--shardsvr --replSet &lt;name&gt;</code> and begin that set first.</p><label>Set and address<input name="at" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="b/other-machine:27018" required><span class="help">The name of the replica set, a slash, and one member or more.</span></label><p class="help">Its databases become part of the cluster. A name that the cluster has already is refused.</p>`, "Add shard", async f => {
    const r = await run({ addShard: f.get("at").trim() });
    await refresh(`Shard ${r.shardAdded} added.`);
  }),
  shdrain: id => names().length < 2 ? say("This is the only shard. Add another before you remove it.") : sure(`Remove shard ${esc(id)}?`, `${many(chunksAt(id), "chunk")}${bytesAt(id) == null ? "" : ` and ${size(bytesAt(id))}`} move to ${esc(names().filter(s => s !== id).join(", "))}. ` + "The balancer moves its data to the other shards, which takes time and load. <b>Once begun, this can't be cancelled.</b> This page then shows the steps that are left.", id, "Remove shard", async () => {
    if (!balancing()) throw Error("Turn the balancer on first. It is what empties the shard.");
    const r = await run({ removeShard: id });
    await refresh(removal(r));
  }),
  shfinish: async id => {
    const r = await run({ removeShard: id });
    await again();
    ask(`Removal of ${esc(id)}`, `<p>${esc(removal(r))}</p>${r.dbsToMove?.length ? `<p>These databases have unsharded collections there: <b>${r.dbsToMove.map(esc).join(", ")}</b>. Move each to another shard, in the list of databases.</p>` : ""}`, "Close", () => {});
  },
  shbalance: async () => {
    const on = !balancing();
    try { await run(on ? { balancerStart: 1 } : { balancerStop: 1 }) } finally { await again() }
    $("[role=switch][name=balancer]")?.focus();
    say(`Balancer ${on ? "on" : "off"}.`);
  },
  shzone: id => ask(`Add ${esc(id)} to a zone`, '<label>Zone<input name="zone" autocomplete="off" spellcheck="false" required><span class="help">A name of your choice, such as EU. A range of a collection\'s shard key can then be kept in it.</span></label>', "Add to zone", async f => { await run({ addShardToZone: id, zone: f.get("zone").trim() }); await refresh("Added to the zone.") }),
  shunzone: a => { const [id, zone] = a.split("\n"); ask(`Take ${esc(id)} out of zone ${esc(zone)}?`, "<p>Data of the zone may move off this shard.</p>", "Take out", async () => { await run({ removeShardFromZone: id, zone }); await refresh("Taken out of the zone.") }) },
  shshard: shardGuide,
  shpickns: (ns, b) => { b.form.elements.ns.value = ns; $$("[data-act=shpickns]", b.form).forEach(x => x.setAttribute("aria-pressed", x === b)) },
  shkey: (t, b) => { b.form.elements.key.value = KEY.text = t; seeRate(); $("#sh-rate", dlg).scrollIntoView({ block: "nearest" }) },
  shchunk: openChunk,
  shlane: s => { CH.shard = s; CH.shown = SHOWN; seeChunks() },
  shmore: () => { CH.shown += SHOWN * 4; seeChunks() },
  shpicknone: () => { CH.picked.clear(); seeChunks() },
  shmerge: i => {
    const { c, chunks } = D.sh.open, a = chunks[i], b = chunks[+i + 1];
    ask("Merge two chunks?", `<p>${rangeText(new Map([["min", a.get("min")], ["max", b.get("max")]]))} becomes one chunk on <b>${esc(a.get("shard"))}</b>. No data moves.</p>`, "Merge", async () => { await run({ mergeChunks: c.ns, bounds: [a.get("min"), b.get("max")] }); CH.on = -1; await refresh("Merged.") });
  },
  shmergeall: () => {
    const { c } = D.sh.open;
    ask("Merge small chunks?", "<p>On each shard, chunks that lie next to each other become one, as far as they stay below the usual size. No data moves.</p><p class=\"help\">Chunks that moved a few minutes ago are left as they are.</p>", "Merge", async () => { const was = total(c.chunks); for (const s of names()) await run({ mergeAllChunksOnShard: c.ns, shard: s }); CH.on = -1; await again(); const now = D.sh.open ? total(D.sh.open.c.chunks) : was; say(now < was ? `${num(was)} chunks became ${num(now)}.` : "There was nothing to merge.") });
  },
  /** One after another, as the cluster moves them. One that fails ends it, and says how far it got. */
  shmovemany: () => {
    const { c, chunks } = D.sh.open, all = chunks.filter(x => CH.picked.has(idOf(x)));
    ask(`Move ${many(all.length, "chunk")}`, `<p>The data is copied while the collection stays in use, one chunk after another.</p><label>To shard<select name="to">${options(targets())}</select></label>${c.balanced && balancing() ? '<p class="help">The balancer may move them again. Turn off balancing for this collection to keep them there.</p>' : ""}<p class="help" id="sh-how" role="status"></p>`, "Move chunks", async f => {
      const to = f.get("to"), go_ = all.filter(x => x.get("shard") !== to); let n = 0;
      if (!go_.length) throw Error(`They are on ${to} already.`);
      try { for (const x of go_) { const e = $("#sh-how"); if (e) e.textContent = `Moving ${num(n + 1)} of ${num(go_.length)}.`; await run({ moveChunk: c.ns, bounds: [x.get("min"), x.get("max")], to }); CH.picked.delete(idOf(x)); n++ } }
      catch (e) { await may(loadSharding()); throw Error(`${n ? `${many(n, "chunk")} moved, then: ` : ""}${e.message}`) }
      CH.picked.clear(); await refresh(`${many(n, "chunk")} moved to ${to}.`);
    });
  },
  shmovedb: db => ask(`Move database ${esc(db)}`, `<p>Its unsharded collections are copied to the other shard. <b>Writes to them wait until that is done.</b></p><label>To shard<select name="to">${options(targets(), D.sh.dbs.find(d => d.get("_id") === db).get("primary"))}</select></label>`, "Move database", async f => { await run({ movePrimary: db, to: f.get("to") }); await refresh(`${db} moved.`) }),
  shcoll: ns => { location.hash = hrefTo("sharding", ns).slice(1) },
  shcollbal: async () => {
    const c = D.sh.open.c, on = !c.balanced;
    await run({ configureCollectionBalancing: c.ns, enableBalancing: on });
    await refresh(`Balancing of ${c.ns} ${on ? "on" : "off"}.`);
  },
  shmove: j => {
    const { c, chunks } = D.sh.open, x = chunks[j];
    ask("Move chunk", `<p>From ${bound(x.get("min"))} up to ${bound(x.get("max"))}, on shard <b>${esc(x.get("shard"))}</b>. The data is copied while the collection stays in use, and writes to the range pause briefly at the end.</p><label>To shard<select name="to">${options(targets(), x.get("shard"))}</select></label>${c.balanced && balancing() ? '<p class="help">The balancer may move it again.</p>' : ""}`, "Move chunk", async f => {
      await run({ moveChunk: c.ns, bounds: [x.get("min"), x.get("max")], to: f.get("to") });
      await refresh("Chunk moved.");
    });
  },
  shsplit: j => {
    const { c, chunks } = D.sh.open, x = chunks[j];
    ask("Split chunk", `<p>From ${bound(x.get("min"))} up to ${bound(x.get("max"))}. No data moves.</p><label>Split at<input name="at" class="mono" autocomplete="off" spellcheck="false" placeholder="${esc(show(c.key))}"><span class="help">A value of the shard key. Leave empty to split in the middle of its documents.</span></label>`, "Split chunk", async f => {
      const at = f.get("at").trim();
      await run({ split: c.ns, ...at ? { middle: parseDoc(at, "A value of the key") } : { bounds: [x.get("min"), x.get("max")] } });
      await refresh("Chunk split.");
    });
  },
  shrange: () => {
    const { c } = D.sh.open, zones = [...new Set(D.sh.shards.flatMap(s => s.tags || []))];
    if (!zones.length) return say("Add a shard to a zone first, in its menu.");
    const x = D.sh.open.chunks[CH.on], typed = (name, label, v) => `<label>${label}<input name="${name}" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="${esc(show(c.key))}" value="${v && !/M(in|ax)Key/.test(show(v)) ? esc(show(v)) : ""}"></label>`;
    const end = (text, max) => text.trim() ? parseDoc(text, "A value of the key") : new Map([...c.key.keys()].map(k => [k, parseDoc(`{ k: ${max ? "MaxKey" : "MinKey"}() }`).get("k")]));
    ask("Add zone range", `<p>Documents whose key is in the range are kept on the shards of the zone, and move there.</p>${typed("min", "From", x?.get("min"))}${typed("max", "Up to, not included", x?.get("max"))}<p class="help">Leave one empty for the beginning or the end of the key.</p><label>Zone<select name="zone">${options(zones)}</select></label>`, "Add range", async f => {
      await run({ updateZoneKeyRange: c.ns, min: end(f.get("min"), false), max: end(f.get("max"), true), zone: f.get("zone") });
      await refresh("Range added.");
    });
  },
  shunrange: j => {
    const { c, zones } = D.sh.open, z = zones[j];
    ask("Remove zone range?", `<p>From ${bound(z.get("min"))} up to ${bound(z.get("max"))}. The data may then be on any shard.</p>`, "Remove range", async () => {
      await run({ updateZoneKeyRange: c.ns, min: z.get("min"), max: z.get("max"), zone: null });
      await refresh("Range removed.");
    });
  },
});
/** What the server says about a removal, in words. */
const removal = r => r.state === "completed" ? `Shard ${r.shard} is removed.` : r.state === "ongoing" ? `Still moving: ${many(r.remaining.chunks, "chunk")} and ${many(r.remaining.dbs, "database")} left.` : "Removal has begun. The data moves now.";

V.sharding = {
  load: loadSharding, html: sharding,
  crumbs: () => CH.ns ? [CH.ns] : [],
  // while a shard is emptied, the page follows
  tick: n => n % 4 || CH.ns || dlg.open || !D.sh?.shards?.some(s => s.draining) ? [] : [loadCluster()],
  show: () => { if (CH.ns || !D.sh?.router || !D.sh.shards || dlg.open || pop.matches(":popover-open")) return; const now = removals(); if (now !== CH.was) { CH.was = now; draw() } },
};
})();
