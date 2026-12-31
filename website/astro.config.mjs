import { defineConfig } from "astro/config";
import { satteri } from "@astrojs/markdown-satteri";
import { fileURLToPath } from "node:url";
import { plugins, titles } from "./src/guide/markdown.mjs";

export default defineConfig({
  // The public address, once there is one: SITE_URL=https://… npm run build. Pages name it as their canonical address.
  site: process.env.SITE_URL || undefined,
  trailingSlash: "ignore",
  // The logo, the dashboard's picture and the measurements come from ../docs, so that the site can't disagree with the repository.
  vite: { server: { fs: { allow: [fileURLToPath(new URL("..", import.meta.url))] } } },
  markdown: {
    processor: satteri({ hastPlugins: plugins }),
    shikiConfig: { transformers: [titles], themes: { light: "github-light-default", dark: "github-dark-default" }, defaultColor: "light-dark()" },
  },
});
