// Checks every built page for what search engines and assistants read. Run after a build: node tools/check_seo.mjs
// With SITE_URL set as it was at the build, it also wants canonical addresses, the sitemap and the share image.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";

const dist = fileURLToPath(new URL("../dist/", import.meta.url));
const site = process.env.SITE_URL?.replace(/\/$/, "");
const faults = [];
const fault = (where, what) => faults.push(`${where}: ${what}`);
const read = (file) => readFileSync(join(dist, file), "utf8");
const files = readdirSync(dist, { recursive: true }).map((f) => relative(dist, join(dist, f)).split(sep).join("/"));

const entities = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", "#39": "'", "#38": "&" };
const decode = (s) => s.replace(/&(#x?[0-9a-f]+|\w+);/gi, (all, e) => entities[e] ?? (e[0] === "#" ? String.fromCodePoint(Number(e[1] === "x" ? "0" + e.slice(1) : e.slice(1))) : all));
const attributes = (tag) => Object.fromEntries([...tag.matchAll(/\s([a-zA-Z_:][-\w:.]*)(?:=(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/g)].map((m) => [m[1].toLowerCase(), decode(m[2] ?? m[3] ?? m[4] ?? "")]));
const tags = (html, name) => [...html.matchAll(new RegExp(`<${name}\\b(?:"[^"]*"|'[^']*'|[^'">])*>`, "gi"))].map((m) => attributes(m[0]));
/** The page without what is not markup. */
const markup = (html) => html.replace(/<!--[\s\S]*?-->/g, "").replace(/(<(script|style)\b[^>]*>)[\s\S]*?(<\/\2>)/g, "$1$3");

const pages = new Map(); // address -> what is in the page
for (const file of files.filter((f) => f.endsWith(".html"))) {
  const path = "/" + file.replace(/(^|\/)index\.html$/, "").replace(/\.html$/, "");
  const html = read(file);
  const body = markup(html);
  const metas = tags(body, "meta");
  const meta = (name) => metas.find((m) => m.name === name || m.property === name)?.content;
  pages.set(path, { html, body, meta, ids: new Set([...body.matchAll(/\sid="([^"]*)"/g)].map((m) => decode(m[1]))), noindex: /noindex/.test(meta("robots") ?? "") });
}

const seen = { title: new Map(), description: new Map() };
const absolute = (path) => new URL(path, site + "/").href;

/** A link from a page: it has to lead to a file, to a heading that is there, and never to an address with a slash at the end. */
function follow(where, from, link) {
  if (/^(mailto:|data:)/.test(link)) return;
  const url = new URL(link, "http://here" + from);
  const own = url.host === "here" || (site && url.origin === new URL(site).origin);
  if (!own || url.hostname === "localhost") return;
  const path = decodeURIComponent(url.pathname);
  if (path.length > 1 && path.endsWith("/")) return fault(where, `link with a slash at the end: ${link}`);
  const page = pages.get(path);
  if (!page && !files.includes(path.slice(1))) return fault(where, `link to nothing: ${link}`);
  const id = decodeURIComponent(url.hash.slice(1));
  // a copy in Markdown has the same headings as its page
  const anchored = page ?? pages.get(path.replace(/\.md$/, ""));
  if (anchored && id && !anchored.ids.has(id)) fault(where, `no such anchor: ${link}`);
}

for (const [path, { html, body, meta, noindex }] of pages) {
  if (!/<html[^>]*\slang="en"/.test(body)) fault(path, "no lang");

  const h1 = tags(body, "h1").length;
  if (h1 !== 1) fault(path, `${h1} h1 headings`);
  let level = 0;
  for (const [, n] of body.matchAll(/<h([1-6])\b/g)) {
    if (+n > level + 1) fault(path, `a heading of level ${n} after level ${level}`);
    level = +n;
  }

  const title = decode(/<title>([^<]*)<\/title>/.exec(body)?.[1] ?? "");
  const description = meta("description") ?? "";
  if (!noindex) {
    if (!title || title.length > 60) fault(path, `title of ${title.length} characters`);
    if (description.length < 110 || description.length > 155) fault(path, `description of ${description.length} characters`);
    if (!title.includes("KalkiDB")) fault(path, "title does not name KalkiDB");
    if (/KalkiDB.*KalkiDB/.test(title)) fault(path, "title names KalkiDB twice");
    for (const [kind, value] of [["title", title], ["description", description]]) {
      if (seen[kind].has(value)) fault(path, `same ${kind} as ${seen[kind].get(value)}`);
      seen[kind].set(value, path);
    }
  }

  const links = tags(body, "link");
  const canonical = links.find((l) => l.rel === "canonical")?.href;
  if (!site || noindex) {
    if (canonical) fault(path, `canonical address ${canonical} where there should be none`);
    if (meta("og:url") || meta("og:image")) fault(path, "og:url or og:image without an address of its own");
  } else {
    if (canonical !== absolute(path)) fault(path, `canonical is ${canonical}`);
    if (meta("og:url") !== canonical) fault(path, "og:url is not the canonical address");
    for (const name of ["og:image", "og:image:width", "og:image:height", "og:image:alt", "twitter:card"]) if (!meta(name)) fault(path, `no ${name}`);
    if (meta("og:image") && !files.includes(new URL(meta("og:image")).pathname.slice(1))) fault(path, "og:image is not there");
  }

  for (const [, data] of html.matchAll(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/g)) {
    try {
      if (!JSON.parse(data)["@type"]) fault(path, "JSON-LD without @type");
    } catch (e) {
      fault(path, `JSON-LD does not parse: ${e.message}`);
    }
  }

  for (const img of tags(body, "img")) {
    if (img.alt === undefined) fault(path, `image without alt: ${img.src}`);
    if (!img.width || !img.height) fault(path, `image without width and height: ${img.src}`);
  }

  for (const a of tags(body, "a")) if (a.href) follow(path, path, a.href);
  for (const l of links) follow(path, path, l.href);
  for (const tag of [...tags(body, "img"), ...tags(body, "script")]) if (tag.src) follow(path, path, tag.src);
}

// The texts for language models: their links lead somewhere, and every page of the guide has its copy.
for (const file of files.filter((f) => f.endsWith(".md") || /^llms.*\.txt$/.test(f))) {
  const text = read(file).replace(/^ *(```+)[\s\S]*?^ *\1/gm, "").replace(/`[^`\n]*`/g, "");
  for (const [, link] of text.matchAll(/\]\(([^)\s]+)\)/g)) if (!link.startsWith("#")) follow("/" + file, "/" + file, link);
}
for (const path of pages.keys()) if (path.startsWith("/guide/") && !files.includes(path.slice(1) + ".md")) fault(path, "no copy in Markdown");
for (const file of ["llms.txt", "llms-full.txt", "robots.txt"]) if (!files.includes(file)) fault("/" + file, "missing");

// llmstxt.org: one heading of level 1, and those of level 2 only for lists of links
if (files.includes("llms.txt")) {
  const [top, ...sections] = read("llms.txt").split(/^## /m);
  if ((top.match(/^# /gm) ?? []).length !== 1 || !/^> /m.test(top)) fault("/llms.txt", "does not begin with a title and a summary");
  for (const section of sections) {
    const [name, ...lines] = section.trim().split("\n");
    if (lines.some((line) => line && !/^- \[[^\]]+\]\([^)]+\)/.test(line))) fault("/llms.txt", `"${name}" is not a list of links`);
  }
}

const robots = files.includes("robots.txt") ? read("robots.txt") : "";
if (site) {
  if (!files.includes("sitemap.xml")) fault("/sitemap.xml", "missing");
  else {
    const listed = [...read("sitemap.xml").matchAll(/<loc>([^<]*)<\/loc>/g)].map((m) => m[1]);
    const wanted = [...pages].filter(([, p]) => !p.noindex).map(([path]) => absolute(path));
    for (const url of wanted) if (!listed.includes(url)) fault("/sitemap.xml", `lacks ${url}`);
    for (const url of listed) if (!wanted.includes(url)) fault("/sitemap.xml", `lists ${url}, which is no page to index`);
  }
  if (!robots.includes(`Sitemap: ${absolute("/sitemap.xml")}`)) fault("/robots.txt", "does not name the sitemap");
} else {
  if (files.includes("sitemap.xml")) fault("/sitemap.xml", "built without SITE_URL");
  if (robots.includes("Sitemap:")) fault("/robots.txt", "names a sitemap without SITE_URL");
}

console.log(faults.length ? faults.join("\n") : `${pages.size} pages, nothing to fix`);
process.exit(faults.length ? 1 : 0);
