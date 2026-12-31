import { getCollection, type CollectionEntry } from "astro:content";

export type GuidePage = CollectionEntry<"guide">;
export const href = (page: GuidePage) => `/guide/${page.id}`;

/** All pages in the order in which they are read. */
export async function allPages(): Promise<GuidePage[]> {
  return (await getCollection("guide")).sort((a, b) => a.data.order - b.data.order);
}
/** The groups in the order of their first pages. */
export function grouped(pages: GuidePage[]): { name: string; pages: GuidePage[] }[] {
  const groups = new Map<string, GuidePage[]>();
  for (const page of pages) groups.set(page.data.group, [...(groups.get(page.data.group) ?? []), page]);
  return [...groups].map(([name, pages]) => ({ name, pages }));
}
