// Fills both servers with the same social network: users, a follower graph, posts in ten languages, likes, comments, materialised timelines.
import { rng, oid, connect } from "./lib.mjs";
import { BSON } from "mongodb";
const { Long, Int32, Double, Decimal128 } = BSON;

export const N = { users: +(process.env.USERS || 4000), posts: +(process.env.POSTS || 40000), likes: +(process.env.LIKES || 150000), comments: +(process.env.COMMENTS || 40000) };
export const T0 = Date.UTC(2026, 9, 1), SPAN = 60 * 86400e3;
export const LANGS = {
  en: ["Zebra", "apple", "Apple", "résumé", "resume", "Résumé", "coöperate", "co-op", "coop", "naïve", "item 10", "item 9", "item 2"],
  de: ["Straße", "Strasse", "Ärger", "Arger", "Zucker", "öffnen", "offen", "Übung", "uber", "Äpfel", "Apfel"],
  sv: ["ångström", "zebra", "ärlig", "öl", "Åre", "adam", "Örebro", "wagner", "vagn"],
  fr: ["cote", "côte", "coté", "côté", "élève", "eleve", "Œuvre", "oeuvre", "ça", "ca"],
  es: ["ñandú", "nandu", "nube", "llama", "luz", "chico", "cinco", "año", "ano"],
  tr: ["ısı", "isi", "İstanbul", "Istanbul", "ışık", "çay", "cay", "şeker", "seker"],
  da: ["Aarhus", "Århus", "æble", "øl", "zoo", "aa", "å"],
  ja: ["さくら", "サクラ", "桜", "ばら", "バラ", "はら", "日本"],
  ru: ["ёлка", "елка", "Ель", "ель", "Яблоко", "йод", "иод"],
  zh: ["中文", "北京", "上海", "阿", "你好"],
};
const TAGS = ["rust", "Rust", "RUST", "mongodb", "database", "café", "cafe", "CAFÉ", "football", "fútbol", "travel", "food", "über", "uber", "news", "ai", "music", "müsik", "art", "cats", "dogs", "日本", "москва", "Москва", "🎉", "summer", "winter", "wm2026"];
const EMOJI = ["🎉", "👍🏽", "👨‍👩‍👧", "❤️", ""];

export function build() {
  const r = rng(20261230), langs = Object.keys(LANGS), users = [], follows = [], posts = [], likes = [], comments = [];
  for (let i = 0; i < N.users; i++) {
    const lang = r.pick(langs), w = r.pick(LANGS[lang]);
    const u = { _id: oid(1, i), handle: `${w}_${i}`, name: `${w} ${r.pick(LANGS[lang])}`, lang, country: r.pick(["SE", "DE", "US", "FR", "TR", "JP", "BR", null]), joined: new Date(T0 - r.int(900) * 86400e3),
      stats: { followers: 0, following: 0, posts: 0 }, interests: r.some(TAGS, r.int(5)), reputation: r.pick([new Int32(r.int(100)), new Double(r() * 100), Long.fromNumber(r.int(100)), Decimal128.fromString((r() * 100).toFixed(2))]) };
    if (r() < 0.1) u.verified = true; if (r() < 0.05) u.privacy = { blocked: Array.from({ length: 1 + r.int(4) }, () => oid(1, r.int(N.users))), hidden: true };
    if (r() < 0.3) u.bio = r.pick(LANGS[lang]) + " " + r.pick(EMOJI);
    users.push(u);
  }
  const seen = new Set();
  for (let i = 0; i < N.users; i++) for (let k = r.int(24); k > 0; k--) {
    const to = r() < 0.5 ? r.zipf(N.users) : (i + 1 + r.int(40)) % N.users;
    if (to === i || to < 0 || seen.has(i * 1e6 + to)) continue; seen.add(i * 1e6 + to);
    follows.push({ _id: oid(2, follows.length), from: oid(1, i), to: oid(1, to), at: new Date(T0 - r.int(300) * 3600e3), close: r() < 0.1, weight: r.pick([1, 2, 3, 0.5]) });
    users[i].stats.following++; users[to].stats.followers++;
  }
  for (let i = 0; i < N.posts; i++) {
    const a = r() < 0.4 ? Math.max(0, r.zipf(N.users)) : r.int(N.users), lang = users[a].lang, tags = r.some(TAGS, r.pick([0, 0, 1, 2, 3, 5]));
    const p = { _id: oid(3, i), author: oid(1, a), at: new Date(T0 + Math.floor((i / N.posts) * SPAN / 60e3) * 60e3), lang, text: Array.from({ length: 2 + r.int(6) }, () => r.pick(LANGS[lang])).join(" ") + (tags.length ? " #" + tags[0] : ""),
      tags, visibility: r.pick(["public", "public", "public", "followers", "private"]), counts: { likes: 0, comments: 0, shares: r.int(50), views: Long.fromNumber(r.int(1e6)) }, score: r() * 10 };
    if (r() < 0.2) p.mentions = Array.from({ length: 1 + r.int(3) }, () => ({ user: oid(1, r.int(N.users)), at: r.int(40) }));
    if (r() < 0.25) p.media = Array.from({ length: 1 + r.int(4) }, (_, k) => ({ kind: r.pick(["image", "video", "gif"]), w: 100 * (1 + r.int(20)), h: r.pick([720, 1080, null]), ...(r() < 0.3 ? { alt: r.pick(LANGS[lang]) } : {}), k }));
    if (r() < 0.12 && i > 10) p.repostOf = oid(3, Math.max(0, i - 1 - r.int(200)));
    if (r() < 0.05) p.poll = { options: ["a", "b", "c"].map((n) => ({ n, votes: r.int(30) })), closes: new Date(T0 + r.int(60) * 86400e3) };
    if (r() < 0.03) p.deletedAt = new Date(T0 + r.int(60) * 86400e3); else if (r() < 0.02) p.deletedAt = null;
    posts.push(p); users[a].stats.posts++;
  }
  const liked = new Set();
  for (let i = 0; i < N.likes; i++) {
    const p = r() < 0.5 ? Math.max(0, r.zipf(N.posts)) : r.int(N.posts), u = r.int(N.users), k = p * 1e5 + u; if (liked.has(k)) continue; liked.add(k);
    likes.push({ _id: { p: oid(3, p), u: oid(1, u) }, post: oid(3, p), user: oid(1, u), kind: r.pick(["like", "like", "love", "haha", "sad"]), at: new Date(+posts[p].at + r.int(3 * 86400) * 1000) }); posts[p].counts.likes++;
  }
  const byPost = new Map();
  for (let i = 0; i < N.comments; i++) {
    const p = Math.max(0, r.zipf(N.posts)), prev = byPost.get(p) || [], parent = prev.length && r() < 0.6 ? r.pick(prev) : null, lang = r.pick(langs);
    const c = { _id: oid(4, i), post: oid(3, p), author: oid(1, r.int(N.users)), parent: parent && parent._id, depth: parent ? parent.depth + 1 : 0, text: r.pick(LANGS[lang]) + " " + r.pick(LANGS[lang]), lang, at: new Date(+posts[p].at + i * 1000), votes: r.int(200) - 50 };
    prev.push(c); byPost.set(p, prev); comments.push(c); posts[p].counts.comments++;
  }
  return { users, follows, posts, likes, comments };
}
export const INDEXES = {
  users: [[{ handle: 1 }, { unique: true, collation: { locale: "en", strength: 2 } }], [{ name: 1, _id: 1 }, { name: "name_sv", collation: { locale: "sv" } }], [{ name: 1, _id: 1 }, { name: "name_de", collation: { locale: "de", strength: 1 } }], [{ interests: 1 }], [{ "stats.followers": -1, _id: 1 }]],
  follows: [[{ from: 1, to: 1 }, { unique: true }], [{ to: 1, at: -1 }], [{ from: 1 }, { name: "close_friends", partialFilterExpression: { close: true } }]],
  posts: [[{ author: 1, at: -1, _id: -1 }], [{ at: -1, _id: -1 }], [{ tags: 1, at: -1 }], [{ "mentions.user": 1, at: -1 }, { sparse: true }], [{ "counts.likes": -1, _id: 1 }, { partialFilterExpression: { visibility: "public" } }], [{ repostOf: 1 }, { sparse: true }], [{ text: "text", tags: "text" }, { weights: { tags: 5 }, default_language: "none", language_override: "nolang" }], [{ "counts.$**": 1 }], [{ tags: 1 }, { name: "tags_ci", collation: { locale: "en", strength: 1 } }]],
  likes: [[{ post: 1, at: -1 }], [{ user: 1, at: -1 }]],
  comments: [[{ post: 1, at: 1 }], [{ parent: 1 }]],
};
export async function seed(servers, data = build()) {
  await Promise.all(Object.values(servers).map(async (s) => {
    await s.db.dropDatabase(); const t = performance.now();
    await s.db.createCollection("handles", { collation: { locale: "en", strength: 1 } });
    for (const [n, docs] of Object.entries(data)) {
      if (process.env.COLLATION) await s.db.createCollection(n, { collation: JSON.parse(process.env.COLLATION) });       // the whole network in one language
      for (let i = 0; i < docs.length; i += 5000) await s.db.collection(n).insertMany(docs.slice(i, i + 5000), { ordered: false });
      for (const [k, o] of INDEXES[n]) await s.db.collection(n).createIndex(k, process.env.COLLATION && k.text ? { ...o, collation: { locale: "simple" } } : o);
    }
    await s.db.collection("handles").insertMany(data.users.map((u) => ({ _id: u._id, tag: u.handle.split("_")[0], n: u.stats.followers })));
    await s.db.createCollection("public_posts", { viewOn: "posts", pipeline: [{ $match: { visibility: "public", deletedAt: null } }, { $set: { hot: { $add: ["$counts.likes", { $multiply: [2, "$counts.comments"] }] } } }] });
    console.log(s.name, "seeded in", Math.round(performance.now() - t), "ms");
  }));
  return data;
}
if (process.argv[1]?.endsWith("seed.mjs")) { const s = await connect(); const d = await seed(s); console.log(Object.fromEntries(Object.entries(d).map(([k, v]) => [k, v.length]))); for (const x of Object.values(s)) await x.client.close(); }
