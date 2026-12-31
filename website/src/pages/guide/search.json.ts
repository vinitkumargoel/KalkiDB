// What the search of the guide looks through: one entry for each section of each page. The page fetches it when someone searches.
import { render } from "astro:content";
import { allPages, href } from "../../guide/pages";

/** Markdown as words: without marks, link targets and the lines of tables. */
const words = (md: string) =>
  md
    .replace(/^ *```.*$/gm, "")
    .replace(/^\|[ :|-]+\|$/gm, "")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[![A-Z]+\]|\*\*|`|^[>#]+ /gm, "")
    .replace(/\\?\|/g, " ")
    .replace(/\s+/g, " ")
    .trim();

export async function GET() {
  const sections = [];
  for (const page of await allPages()) {
    const { headings } = await render(page);
    const parts = [""];
    let code = false;
    for (const line of (page.body ?? "").split("\n")) {
      if (/^ *```/.test(line)) code = !code;
      if (!code && /^#{2,4} /.test(line)) parts.push("");
      else parts[parts.length - 1] += line + "\n";
    }
    if (parts.length !== headings.length + 1) throw new Error(`${page.id}: ${headings.length} headings, but ${parts.length - 1} were found for the search`);
    parts.forEach((part, i) => {
      const heading = headings[i - 1];
      sections.push({ group: page.data.group, page: page.data.title, heading: heading?.text ?? "", href: href(page) + (heading ? `#${heading.slug}` : ""), text: (i ? "" : page.data.description + " ") + words(part) });
    });
  }
  return Response.json(sections);
}
