import { defineCollection } from "astro:content";
import { glob } from "astro/loaders";
import { z } from "astro/zod";

// One Markdown file for each page of the guide: content/guide/<slug>.md becomes /guide/<slug>. Its group and place are in src/guide/pages.ts.
const guide = defineCollection({
  loader: glob({ pattern: "**/*.md", base: "./content/guide" }),
  schema: z.object({
    title: z.string(),
    description: z.string(),
    seo: z.string().max(60),
  }),
});

export const collections = { guide };
