// /sitemap.xml, only when the address of the site is known: SITE_URL at the build.
import type { APIRoute } from "astro";
import { allPages, href } from "../guide/pages";
import { address } from "../seo";
import { pages } from "../site";

export const getStaticPaths = () => (import.meta.env.SITE ? [{ params: { map: "sitemap" } }] : []);

export const GET: APIRoute = async ({ site }) => {
  const paths = [...pages, ...(await allPages()).map(href)];
  const urls = paths.map((path) => `  <url><loc>${address(path, site)}</loc></url>`).join("\n");
  return new Response(`<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${urls}\n</urlset>\n`, {
    headers: { "Content-Type": "application/xml; charset=utf-8" },
  });
};
