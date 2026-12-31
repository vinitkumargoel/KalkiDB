"use strict";
// The page Buckets: all of them.

// ---- buckets ----
const BUCKETS_PAGE = {
  load: async () => { await Promise.all([loadBuckets(), F.all === "keys" ? loadS3Keys() : F.all === "use" ? null : loadStorage()]) },
  html: () => head("Buckets", "Files, stored beside the database. Programs use them with S3's protocol.", F.all === "keys" ? ME.auth && F.keys ? btn("news3key", "New key", "main") : "" : F.all === "buckets" && F.writes && F.buckets?.length ? btn("newbucket", "New bucket", "main") : "")
    + tabsOf(BUCKETS_TABS, F.all) + { buckets: bucketList, overview: storagePage, keys: s3KeysPage, use: usePage }[F.all](),
  get tick() { return F.all === "overview" ? storageTick : undefined },
  show: storageShow,
};
function bucketList() {
  const stats = new Map((O.d?.buckets || []).map(b => [b.name, b]));
  return !F.buckets.length ? noBuckets() : table(["Bucket", "Created", ">Files", ">Size", "Limit"], F.buckets.map(b => { const s = stats.get(b.name), of = s && storeLimit(s); return `<tr data-act="storebucket" data-arg="${esc(b.name)}" tabindex="0"><td><span class="named">${sign("buckets")}<b>${esc(b.name)}</b></span></td><td class="nowrap">${b.at ? day(b.at) : ""}</td><td class="n">${!s ? "" : s.files == null ? '<span class="help">Counting</span>' : num(s.files)}</td><td class="n">${s?.bytes == null ? "" : size(s.bytes)}</td><td class="wide">${of == null ? '<span class="help">None</span>' : `<div class="share"><span>${num(of)}%</span>${meter(of)}</div>`}</td></tr>` }))
    + (O.d ? `<p class="help">${storedLine()}.</p>` : "");
}

V.buckets = BUCKETS_PAGE;
