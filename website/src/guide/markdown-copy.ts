// The guide as plain Markdown, for language models: /guide/<slug>.md and /llms-full.txt. Made from the same files as the pages.
import { address } from "../seo";
import { image, imageFile, imagePublished, imageUrl, published, release } from "../site";
import { href, type GuidePage } from "./pages";

// These pages tell how to get something out of the repository.
const needsRepository = ["install", "first-steps", "embedded", "node-clients"];
// These pages start the Docker image by its name in the registry.
const namesImage = ["install", "first-steps"];
const notPublic = "KalkiDB's source, downloads and Docker image can't be reached by everyone yet. This page describes how it works once they can.";

/** What a page has to say first, as Markdown and as a box on the page: nothing once all it names can be reached. */
export function notice(id: string): { kind: string; text: string; code?: string } | undefined {
  if (!published && needsRepository.includes(id)) return { kind: "Not public yet", text: notPublic };
  if (!imagePublished && namesImage.includes(id)) {
    return {
      kind: "The Docker image is a download for now",
      text: `It isn't in the registry yet. Load it with these commands, and write kalkidb:${release} wherever this page has ${image}:latest or ${image}:${release}.`,
      code: `curl -LO ${imageUrl}\ndocker load -i ${imageFile}`,
    };
  }
}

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
  const says = notice(page.id);
  const note = says ? `> ${says.kind}: ${says.text}\n\n${says.code ? `\`\`\`bash\n${says.code}\n\`\`\`\n\n` : ""}` : "";
  const from = site ? `Web page: ${address(href(page), site)}\n\n` : "";
  return `${"#".repeat(depth)} ${page.data.title}\n\n${page.data.description}\n\n${from}${note}${body.join("\n")}\n`;
}

export const text = (body: string, type = "text/plain") => new Response(body, { headers: { "Content-Type": `${type}; charset=utf-8` } });
