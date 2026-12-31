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

const LANGUAGES = { bash: "Terminal", js: "JavaScript", python: "Python", go: "Go", java: "Java", csharp: "C#", rust: "Rust", c: "C", json: "JSON", yaml: "YAML", html: "HTML", nginx: "nginx", markdown: "Markdown" };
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
        const button = element("button", { type: "button", className: ["copy"] }, [text("Copy")]);
        const caption = element("figcaption", {}, [element("span", {}, [text(inShell ? "KalkiDB shell" : (LANGUAGES[language] ?? "Text"))]), button]);
        ctx.replaceNode(node, element("figure", { className: ["code"] }, [caption, node]));
      },
    },
    {
      // options such as --s3 are not torn apart at the end of a line
      filter: ["code"],
      visit(node, ctx) {
        if (ctx.parent(node).tagName !== "pre" && ctx.textContent(node).length <= 28) ctx.setProperty(node, "className", ["short"]);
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

/** Keeps the title of a code block, which the highlighter would drop. */
export const titles = {
  name: "guide-titles",
  pre(node) {
    const title = /title="([^"]+)"/.exec(this.options.meta?.__raw ?? "")?.[1];
    if (title) node.properties["data-title"] = title;
  },
};
export const plugins = [callouts, links, frames, headings];
