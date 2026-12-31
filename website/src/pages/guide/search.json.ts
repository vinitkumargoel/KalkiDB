// What the search of the guide looks through: one entry for each section of each page. The page fetches it when someone searches.
import { render } from "astro:content";
import type { Section } from "../../guide/find";
import { allPages, groupOf, href } from "../../guide/pages";

/** Markdown as words: without marks and link targets, and with a dot between the cells of a table. */
const words = (md: string) =>
  md
    .replace(/^ *\|[ :|-]+\|$/gm, "")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[![A-Z]+\]|\*\*|`|^ *(>|#+|[-*]|\d+\.) +/gm, "")
    .replace(/^ *\|(.*)\| *$/gm, (_, row: string) => row.split(/(?<!\\)\|/).map((cell) => cell.trim().replaceAll("\\|", "|")).filter(Boolean).join(" · ") + ". ")
    .replace(/\s+/g, " ")
    .replace(/([.!?:])\. /g, "$1 ")
    .trim();

export async function GET() {
  const sections: Section[] = [];
  for (const page of await allPages()) {
    const { headings } = await render(page);
    const parts = [{ text: "", code: "" }];
    let fence = false;
    for (const line of (page.body ?? "").split("\n")) {
      if (/^ *```/.test(line)) fence = !fence;
      else if (fence) parts.at(-1)!.code += line.trim() + "\n";
      else if (/^#{2,4} /.test(line)) parts.push({ text: "", code: "" });
      else parts.at(-1)!.text += line + "\n";
    }
    if (parts.length !== headings.length + 1) throw new Error(`${page.id}: ${headings.length} headings, but ${parts.length - 1} were found for the search`);
    parts.forEach((part, i) => {
      const heading = headings[i - 1];
      sections.push({ group: groupOf(page), page: page.data.title, heading: heading?.text ?? "", href: href(page) + (heading ? `#${heading.slug}` : ""), text: (i ? "" : page.data.description + " ") + words(part.text), code: part.code.replace(/\s+/g, " ").trim() });
    });
  }
  return Response.json(sections);
}
