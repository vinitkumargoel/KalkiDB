// Addresses and structured data for search engines and AI assistants.

/** The address of a page: no slash at the end, except for the homepage. In a build the pathname has one. */
export const pagePath = (pathname: string) => pathname.replace(/(.)\/$/, "$1");
/** With SITE_URL the full address, without it the path: no address is ever made up. */
export const address = (path: string, site: URL | undefined) => (site ? new URL(path, site).href : path);
/** JSON for a script element. "<" is escaped, so that no text can end the element. */
export const json = (data: unknown) => JSON.stringify(data).replace(/</g, "\\u003c");
