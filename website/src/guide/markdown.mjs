// What the guide's Markdown can do beyond the usual: callouts, links between its pages, and frames around code and tables.
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";

const element = (tagName, properties, children) => ({ type: "element", tagName, properties, children });
const text = (value) => ({ type: "text", value });

const CALLOUTS = { NOTE: "Note", TIP: "Tip", WARNING: "Careful" };
/** "> [!NOTE]" becomes a box with its name on top. */
const callouts = {
  name: "guide-callouts",
  element: {
    filter: ["blockquote"],
    visit(node, ctx) {
      const at = node.children.findIndex((c) => c.type === "element" && c.tagName === "p");
      const [first, ...others] = at < 0 ? [] : node.children[at].children;
      const mark = first?.type === "text" && /^\[!([A-Z]+)\]\s*/.exec(first.value);
      if (!mark) return;
      const kind = CALLOUTS[mark[1]];
      if (!kind) throw new Error(`There is no callout ${mark[0].trim()} (${ctx.fileURL})`);
      const said = element("p", {}, [text(first.value.slice(mark[0].length)), ...others]);
      ctx.replaceNode(node, element("aside", { className: ["callout", mark[1].toLowerCase()] }, [element("p", { className: ["kind"] }, [text(kind)]), said, ...node.children.slice(at + 1)]));
    },
  },
};

/** Pages name each other by file, as "backups.md#to-s3", which also works where the repository is read. */
const links = {
  name: "guide-links",
  element: {
    filter: ["a"],
    visit(node, ctx) {
      const to = /^([a-z0-9-]+)\.md(#.*)?$/.exec(node.properties.href ?? "");
      if (!to) return;
      if (ctx.fileURL && !existsSync(fileURLToPath(new URL(`${to[1]}.md`, ctx.fileURL)))) throw new Error(`There is no page ${to[1]}.md, which ${ctx.fileURL} links to`);
      ctx.setProperty(node, "href", `/guide/${to[1]}${to[2] ?? ""}`);
    },
  },
};

const LANGUAGES = { bash: "Terminal", js: "JavaScript", python: "Python", ts: "TypeScript", toml: "TOML", ini: "Settings", jsonc: "JSON", go: "Go", java: "Java", csharp: "C#", rust: "Rust", c: "C", json: "JSON", yaml: "YAML", html: "HTML", nginx: "nginx", markdown: "Markdown" };
const SIGN = /(?<=[a-zA-Z0-9)][_./|-])(?=[a-zA-Z0-9])/;
/** Long names also between their words, as in tlsAllow|Connections|Without|Certificates. */
const NAME = /(?<=[a-zA-Z0-9)][_./|-])(?=[a-zA-Z0-9])|(?<=[a-z0-9])(?=[A-Z][a-z])/;
/** How many tables each page has had so far, so that no two of them have the same name. */
const tables = new Map();
/** Code says what it is and can be copied. What stands in the shell has the title "shell": tools/check_guide.py runs it. */
const frames = {
  name: "guide-frames",
  element: [
    {
      filter: ["pre"],
      visit(node, ctx) {
        const { dataTitle, "data-title": title = dataTitle, dataLanguage, "data-language": language = dataLanguage } = node.properties;
        const inShell = language === "js" && /^(shell|cluster)\b/.test(title ?? "");
        const tab = node.properties["data-tab"] ?? node.properties.dataTab;
        // a title with a dot is the name of a file; the others are for the tests
        const file = /^\S+\.\w+$/.test(title ?? "") && title;
        const button = element("button", { type: "button", "data-copy": "", hidden: true }, [text("Copy")]);
        const name = element("span", { className: [file ? "file" : "kind"] }, [text(file || (inShell ? "KalkiDB shell" : (LANGUAGES[language] ?? "Text")))]);
        ctx.replaceNode(node, element("figure", { className: ["code-frame"], ...(tab && { "data-tab": tab }) }, [element("figcaption", {}, [name, button]), node]));
      },
    },
    {
      // options such as --s3 are not torn apart at the end of a line
      filter: ["code"],
      visit(node, ctx) {
        const length = ctx.textContent(node).length;
        if (ctx.parent(node).tagName !== "pre" && length <= 28) ctx.setProperty(node, "className", length <= 12 ? ["short", "tiny"] : ["short"]);
      },
    },
    {
      filter: ["table"],
      visit(node, ctx) {
        const page = String(ctx.fileURL);
        tables.set(page, (tables.get(page) ?? 0) + 1);
        ctx.wrapNode(node, element("div", { className: ["table"], tabIndex: 0, role: "region", ariaLabel: `Table ${tables.get(page)}` }, []));
      },
    },
    {
      // the empty corner of a table is no heading, and a screen reader would announce it as one
      filter: ["th"],
      visit(node, ctx) {
        if (!ctx.textContent(node).trim()) ctx.replaceNode(node, element("td", node.properties, node.children));
      },
    },
  ],
};
/** In the first column of a table, a name may go on below after _ . / | or -, and a long one between its words, but not in the middle of a word. */
const names = {
  name: "guide-names",
  element: {
    filter: ["code"],
    visit(node, ctx) {
      const cell = ctx.parent(node);
      if (cell?.tagName !== "td" || ctx.parent(cell).children.find((c) => c.type === "element" && c.tagName === "td") !== cell) return;
      const name = ctx.textContent(node);
      const parts = name.split(name.length > 18 ? NAME : SIGN);
      if (parts.length > 1) ctx.replaceNode(node, element("code", node.properties, parts.flatMap((part, i) => (i ? [element("wbr", {}, []), text(part)] : [text(part)]))));
    },
  },
};
/** Room beside a heading for the link to it. The page's script gives it its address, which is known only later. */
const headings = {
  name: "guide-headings",
  element: {
    filter: ["h2", "h3", "h4"],
    visit(node, ctx) {
      const anchor = element("a", { className: ["anchor"], ariaLabel: `Link to the section “${ctx.textContent(node)}”` }, []);
      ctx.replaceNode(node, element("div", { className: ["heading", `of-${node.tagName}`] }, [node, anchor]));
    },
  },
};

const tabOf = (node) => node?.type === "element" && node.tagName === "figure" && (node.properties["data-tab"] ?? node.properties.dataTab);
/** Blocks of code with a tab="…" that follow each other become one block. Without scripts all of them show, each under its name. */
const tabs = {
  name: "guide-tabs",
  element: {
    filter: ["figure"],
    visit(node, ctx) {
      if (!tabOf(node)) return;
      const beside = ctx.parent(node).children.filter((c) => c.type !== "text" || c.value.trim());
      // the node is found again by what it says: a page can have several runs with the same names, and a frame has no position
      const said = ctx.textContent(node);
      const at = beside.findIndex((c) => c === node || (tabOf(c) === tabOf(node) && ctx.textContent(c) === said));
      if (tabOf(beside[at - 1])) return ctx.removeNode(node);
      let end = at + 1;
      while (tabOf(beside[end])) end++;
      const run = beside.slice(at, end);
      const names = run.map(tabOf);
      if (new Set(names).size !== names.length) throw new Error(`Two tabs beside each other are called the same: ${names.join(", ")} (${ctx.fileURL})`);
      const list = element("div", { className: ["names"] }, names.map((name) => element("button", { type: "button", "data-tab": name }, [text(name)])));
      ctx.replaceNode(node, element("div", { className: ["tabs"] }, [list, ...run]));
    },
  },
};

/** Keeps the title and the tab of a code block, which the highlighter would drop. */
export const titles = {
  name: "guide-titles",
  pre(node) {
    for (const [, name, value] of (this.options.meta?.__raw ?? "").matchAll(/\b(title|tab)="([^"]+)"/g)) node.properties[`data-${name}`] = value;
  },
};
export const plugins = [callouts, links, frames, names, tabs, headings];
