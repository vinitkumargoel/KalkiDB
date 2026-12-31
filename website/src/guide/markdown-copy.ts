// The guide as plain Markdown, for language models: /guide/<slug>.md and /llms-full.txt. Made from the same files as the pages.
import { address } from "../seo";
import { published } from "../site";
import { href, type GuidePage } from "./pages";

// These pages tell how to get something out of the repository.
export const needsRepository = ["install", "first-steps", "embedded", "node-clients"];
export const notPublic = "KalkiDB's source, downloads and Docker image can't be reached by everyone yet. This page describes how it works once they can.";

/** The text of one page. `depth` is the level of its title: 1 alone, 2 within the whole guide. */
export function markdown(page: GuidePage, site: URL | undefined, depth = 1): string {
  let fence = "";
  const body = page.body!.trim().split("\n").map((line) => {
    const mark = /^\s*(`{3,}|~{3,})/.exec(line)?.[1];
    if (mark) {
      if (!fence) {
        fence = mark;
        // titles are for the page and the tests, but a tab has to say here too which of several ways it is
        const tab = / tab="([^"]*)"/.exec(line)?.[1];
        const plain = line.replace(/ (title|tab)="[^"]*"/g, "");
        return tab ? `${/^\s*/.exec(line)![0]}${tab}:\n\n${plain}` : plain;
      }
      if (mark.startsWith(fence)) fence = "";
      return line;
    }
    if (fence) return line;
    return line
      .replace(/^(#{2,5}) /, (_, level) => "#".repeat(level.length + depth - 1) + " ")
      .replace(/\]\(([a-z0-9-]+)\.md(#[^)]*)?\)/g, (_, to, part = "") => `](${address(`/guide/${to}.md`, site)}${part})`);
  });
  const note = !published && needsRepository.includes(page.id) ? `> Not public yet: ${notPublic}\n\n` : "";
  const from = site ? `Web page: ${address(href(page), site)}\n\n` : "";
  return `${"#".repeat(depth)} ${page.data.title}\n\n${page.data.description}\n\n${from}${note}${body.join("\n")}\n`;
}

export const text = (body: string, type = "text/plain") => new Response(body, { headers: { "Content-Type": `${type}; charset=utf-8` } });
