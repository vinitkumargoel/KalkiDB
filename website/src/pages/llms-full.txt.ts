// The facts of llms.txt and the whole guide as one Markdown text.
import type { APIRoute } from "astro";
import { allPages } from "../guide/pages";
import { facts } from "../guide/facts";
import { markdown, text } from "../guide/markdown-copy";

export const GET: APIRoute = async ({ site }) =>
  text(`# KalkiDB guide\n\n${facts}\n\n${(await allPages()).map((page) => markdown(page, site, 2)).join("\n")}`);
