// The whole guide as one Markdown text.
import type { APIRoute } from "astro";
import { allPages } from "../guide/pages";
import { markdown, text } from "../guide/markdown-copy";
import { summary, tagline } from "../site";

export const GET: APIRoute = async ({ site }) =>
  text(`# KalkiDB guide\n\n> ${tagline}\n\n${summary}\n\n${(await allPages()).map((page) => markdown(page, site, 2)).join("\n")}`);
