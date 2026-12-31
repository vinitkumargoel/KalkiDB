import type { APIRoute } from "astro";
import { allPages } from "../../guide/pages";
import { markdown, text } from "../../guide/markdown-copy";

export async function getStaticPaths() {
  return (await allPages()).map((page) => ({ params: { slug: page.id }, props: { page } }));
}
export const GET: APIRoute = ({ props, site }) => text(markdown(props.page, site), "text/markdown");
