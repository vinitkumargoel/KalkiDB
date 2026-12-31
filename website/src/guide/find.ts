// How the search of the guide finds and ranks. It knows nothing of the page, so that tools/check_search.mjs can test it.

/** One section of a page, as /guide/search.json has it. The first section of a page has no heading. */
export interface Section { group: string; page: string; heading: string; href: string; text: string; code: string }
interface Kept { s: Section; page: string; heading: string; text: string; code: string }
export interface Index { sections: Kept[]; vocabulary: Map<string, number> }
export interface Found { sections: Section[]; words: string[]; total: number; /** false: no section has every word */ all: boolean; /** what was read in place of a word that is nowhere */ instead: [string, string][] }

// words that say nothing about what is looked for
const small = new Set("a an and are can do does for from how i in is it my of on or the to what with".split(" "));
// what people call things that the guide calls otherwise
const alike: Record<string, string[]> = {
  auth: ["password", "sign in", "first user"], authentication: ["password", "sign in", "first user"], login: ["password", "sign in", "first user"], ssl: ["tls"], https: ["tls"],
  join: ["$lookup"], joins: ["$lookup"], sum: ["$sum"], schema: ["validat"], crash: ["breaks"], upgrade: ["updat"], migrate: ["move"], migration: ["move"],
  lambda: ["serverless"], edge: ["cloudflare"], cluster: ["replica set", "shard"], config: ["option"], configuration: ["option"], env: ["environment variable"],
  python: ["connect"], pymongo: ["connect"], node: ["connect"], "node.js": ["connect"], nodejs: ["connect", "node.js"], go: ["connect"], golang: ["connect"], java: ["connect"], "c#": ["connect"],
  cursor: ["mcp"], claude: ["mcp"], llm: ["mcp"], embedding: ["vector"], embeddings: ["vector"], geo: ["2dsphere"], slow: ["performance"], logs: ["log"], upload: ["putobject"], url: ["address"],
};
const escaped = (w: string) => w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

export function prepare(sections: Section[]): Index {
  const vocabulary = new Map<string, number>();
  const kept = sections.map((s) => ({ s, page: s.page.toLowerCase(), heading: s.heading.toLowerCase(), text: s.text.toLowerCase(), code: s.code.toLowerCase() }));
  for (const k of kept) for (const [w] of `${k.page} ${k.heading} ${k.text} ${k.code}`.matchAll(/[$a-z][a-z0-9]{3,}/g)) vocabulary.set(w, (vocabulary.get(w) ?? 0) + 1);
  return { sections: kept, vocabulary };
}

/** How many letters are wrong, missing, too many or swapped, up to `most`. */
function apart(a: string, b: string, most: number): number {
  if (Math.abs(a.length - b.length) > most) return most + 1;
  let before: number[] = [], last = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const row = [i];
    for (let j = 1; j <= b.length; j++) {
      row[j] = Math.min(last[j] + 1, row[j - 1] + 1, last[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
      if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) row[j] = Math.min(row[j], before[j - 2] + 1);
    }
    [before, last] = [last, row];
  }
  return last[b.length];
}
/** The word of the guide that was meant by one it doesn't have. */
function meant(word: string, vocabulary: Index["vocabulary"]): string | undefined {
  if (word.length < 4 || /\d/.test(word)) return;
  const most = word.length < 8 ? 1 : 2;
  let best: string | undefined, near = most + 1, often = 0;
  for (const [w, n] of vocabulary) {
    const d = apart(word, w, most);
    if (d < near || (d === near && d <= most && n > often)) [best, near, often] = [w, d, n];
  }
  return best;
}

/** How well one word fits a text: 1 when a word is the same or its plural, 0.7 when one begins with it, 0.3 inside of one. */
function fit(text: string, word: string): number {
  let best = 0;
  for (let at = text.indexOf(word); at >= 0; at = text.indexOf(word, at + 1)) {
    const starts = at === 0 || !/[a-z0-9]/.test(text[at - 1]) || !/[a-z0-9]/.test(word[0]);
    if (starts && /^s?(?![a-z0-9])/.test(text.slice(at + word.length, at + word.length + 2))) return 1;
    best = Math.max(best, starts ? 0.7 : 0.3);
  }
  return best;
}
const times = (text: string, word: string) => Math.min(text.split(word).length - 1, 4);

function value(k: Kept, word: string): number {
  const inPage = fit(k.page, word) * (k.heading ? 5 : 32);
  const inText = fit(k.text, word), inCode = fit(k.code, word);
  return fit(k.heading, word) * 14 + inPage + inText * (2 + times(k.text, word)) + inCode * (1 + times(k.code, word) / 2);
}

export function find({ sections, vocabulary }: Index, asked: string, most = 14): Found {
  const typed = asked.toLowerCase().split(/[\s,;?]+/).filter(Boolean);
  const told = typed.filter((w) => !small.has(w));
  const instead: [string, string][] = [];
  const words = [...new Set(told.length ? told : typed)].map((w) => {
    if (alike[w] || sections.some((k) => k.page.includes(w) || k.heading.includes(w) || k.text.includes(w) || k.code.includes(w))) return w;
    const other = meant(w, vocabulary);
    if (other) instead.push([w, other]);
    return other ?? w;
  });
  const phrase = words.join(" ");
  const scored = sections.map((k) => {
    let has = 0, sum = 0;
    for (const w of words) {
      const n = Math.max(value(k, w), ...(alike[w] ?? []).map((other) => value(k, other) * 0.6));
      if (n) has++;
      sum += n;
    }
    if (words.length > 1) sum += (k.heading.includes(phrase) || (!k.heading && k.page.includes(phrase)) ? 20 : 0) + (k.text.includes(phrase) || k.code.includes(phrase) ? 8 : 0);
    return { s: k.s, has, sum };
  }).filter((x) => x.has);
  const full = scored.filter((x) => x.has === words.length);
  const found = (full.length ? full : scored).sort((a, b) => b.has - a.has || b.sum - a.sum);
  // the best sections of a page stand together, where its best one is, and one page can't fill the list
  const pages = new Map<string, Section[]>();
  for (const { s } of found) {
    const of = pages.get(s.page) ?? [];
    if (of.length < 3) pages.set(s.page, [...of, s]);
  }
  return { sections: [...pages.values()].flat().slice(0, most), words: [...new Set(words.flatMap((w) => [w, ...(alike[w] ?? [])]))], total: found.length, all: full.length > 0 || !words.length, instead };
}

/** Text in parts, every second of which is a word that was looked for. It begins a little before the first of them. */
export function excerpt(text: string, words: string[], most: number): string[] {
  const low = text.toLowerCase();
  const first = Math.min(...words.map((w) => low.indexOf(w)).filter((i) => i >= 0), text.length);
  let from = first === text.length || first < 50 ? 0 : text.indexOf(" ", first - 40) + 1;
  if (from > first) from = first;
  let to = from + most;
  if (to < text.length) to = Math.max(text.lastIndexOf(" ", to), from + 1);
  const cut = (from ? "… " : "") + text.slice(from, to) + (to < text.length ? " …" : "");
  const longest = [...words].sort((a, b) => b.length - a.length);
  return longest.length ? cut.split(new RegExp(`(${longest.map(escaped).join("|")})`, "gi")) : [cut];
}
